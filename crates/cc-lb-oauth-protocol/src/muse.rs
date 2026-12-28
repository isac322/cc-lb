//! Muse Code (Meta) device login and OAuth-token-to-API-key exchange.
//!
//! The OAuth access token only authenticates the key exchange. Inference uses
//! the API key the exchange returns.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use thiserror::Error;
use url::Url;

/// Public installed-app client used by Muse Code.
pub const MUSE_OAUTH_CLIENT_ID: &str = "1031625952748946";
pub const MUSE_DEVICE_AUTHORIZATION_URL: &str = "https://auth.meta.com/oidc/device/authorization/";
pub const MUSE_DEVICE_TOKEN_URL: &str = "https://auth.meta.com/oidc/device/token/";
pub const MUSE_DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
pub const MUSE_KEY_EXCHANGE_URL: &str = "https://api.meta.ai/muse-code/key";
pub const MUSE_KEY_EXCHANGE_API_VERSION: &str = "1.0.0";

const REDACTED: &str = "[REDACTED]";

/// Successful device-token response. Meta sends no expiry or refresh token
/// today; a refresh token is kept if one ever appears.
#[derive(Deserialize)]
pub struct MuseTokenGrant {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
}

impl fmt::Debug for MuseTokenGrant {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MuseTokenGrant")
            .field("access_token", &REDACTED)
            .finish_non_exhaustive()
    }
}

/// Response of [`MUSE_KEY_EXCHANGE_URL`]: the API key, account, plan, and usage.
#[derive(Clone, Deserialize)]
pub struct MuseKeyExchange {
    pub api_key: String,
    pub base_url: String,
    #[serde(default, deserialize_with = "lenient_bool")]
    pub is_subs_active: Option<bool>,
    #[serde(default, deserialize_with = "lenient_text")]
    pub subs_tier_id: Option<String>,
    #[serde(default, deserialize_with = "lenient_text")]
    pub subs_tier_name: Option<String>,
    #[serde(default, deserialize_with = "lenient_text")]
    pub user_email: Option<String>,
    #[serde(default, deserialize_with = "lenient_text")]
    pub user_full_name: Option<String>,
    #[serde(default)]
    pub subs_usage: Option<serde_json::Value>,
}

impl MuseKeyExchange {
    /// Comparable account identity: the trimmed, lowercased email.
    pub fn account_id(&self) -> Option<String> {
        self.user_email.as_deref().and_then(muse_account_id)
    }

    /// The validated origin the key was issued for.
    pub fn api_origin(&self) -> Option<Url> {
        muse_api_origin(&self.base_url)
    }
}

impl fmt::Debug for MuseKeyExchange {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("MuseKeyExchange")
            .field("api_key", &REDACTED)
            .field("is_subs_active", &self.is_subs_active)
            .field("subs_tier_id", &self.subs_tier_id)
            .finish_non_exhaustive()
    }
}

/// Display fields must not fail a login when Meta changes their type.
fn lenient_text<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(text) => Some(text.trim().to_owned()).filter(|t| !t.is_empty()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    })
}

fn lenient_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    Ok(serde_json::Value::deserialize(deserializer)?.as_bool())
}

pub fn muse_account_id(email: &str) -> Option<String> {
    let email = email.trim();
    (!email.is_empty()).then(|| email.to_lowercase())
}

/// Accepts only `https://<host>.meta.ai` on the default port, without
/// credentials, and returns the bare origin.
pub fn muse_api_origin(base_url: &str) -> Option<Url> {
    let mut url = Url::parse(base_url).ok()?;
    let trusted = url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .host_str()
            .and_then(|host| host.strip_suffix(".meta.ai"))
            .is_some_and(|label| !label.is_empty());
    if !trusted {
        return None;
    }
    url.set_path("/");
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

/// OAuth grant awaiting its key exchange. Serialize it only into sealed storage.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MuseImportedGrant {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
}

impl fmt::Debug for MuseImportedGrant {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("MuseImportedGrant([REDACTED])")
    }
}

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum MuseImportError {
    #[error(
        "this file holds only a Meta API key; create a muse_api_key upstream with that key instead"
    )]
    ApiKeyOnly,
    #[error("access_token must be a non-empty string")]
    MissingAccessToken,
    #[error("refresh_token must be a string")]
    InvalidRefreshToken,
}

/// Reads a Muse Code `auth.json` document or a cc-lb token bundle. Any API key
/// in the document is ignored: cc-lb always mints its own through the exchange.
pub fn parse_muse_import(
    document: &serde_json::Value,
) -> Result<MuseImportedGrant, MuseImportError> {
    let grant = match document.get("providers") {
        Some(providers) => providers.get("meta"),
        None => Some(document),
    };
    let field = |name: &'static str| {
        grant
            .and_then(|grant| grant.get(name))
            .filter(|value| !value.is_null())
    };
    let access_token = match field("access_token") {
        Some(value) => value
            .as_str()
            .map(str::trim)
            .filter(|token| !token.is_empty())
            .ok_or(MuseImportError::MissingAccessToken)?,
        None if field("api_key").is_some() => return Err(MuseImportError::ApiKeyOnly),
        None => return Err(MuseImportError::MissingAccessToken),
    };
    let refresh_token = match field("refresh_token") {
        Some(value) => Some(
            value
                .as_str()
                .ok_or(MuseImportError::InvalidRefreshToken)?
                .trim(),
        )
        .filter(|token| !token.is_empty()),
        None => None,
    };
    Ok(MuseImportedGrant {
        access_token: access_token.to_owned(),
        refresh_token: refresh_token.map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn exchange_reads_the_measured_response_and_redacts_the_key() {
        let exchange: MuseKeyExchange = serde_json::from_value(json!({
            "api_key": "LLM_1_test", "base_url": "https://api.meta.ai/v1",
            "has_payment_method": false, "require_payment": false,
            "is_subs_active": true, "can_subscribe": false, "user_avatar_url": null,
            "user_full_name": "Test User", "user_email": " Alice@Example.com ",
            "subs_tier_id": "7", "subs_tier_name": "Muse Code Power Usage",
            "subs_usage": {"tier": "7"}
        }))
        .expect("measured response");
        assert_eq!(exchange.account_id().as_deref(), Some("alice@example.com"));
        assert_eq!(
            exchange.api_origin().expect("origin").as_str(),
            "https://api.meta.ai/"
        );
        assert!(!format!("{exchange:?}").contains("LLM_1_test"));

        let numeric: MuseKeyExchange = serde_json::from_value(json!({
            "api_key": "LLM_1_test", "base_url": "https://api.meta.ai/v1", "subs_tier_id": 7
        }))
        .expect("display fields never fail a login");
        assert_eq!(numeric.subs_tier_id.as_deref(), Some("7"));
        assert_eq!(numeric.account_id(), None);
    }

    #[test]
    fn api_origin_accepts_only_https_meta_ai_hosts() {
        for rejected in [
            "http://api.meta.ai/v1",
            "https://meta.ai/v1",
            "https://api.meta.ai.example.com/v1",
            "https://evilmeta.ai/v1",
            "https://user:pw@api.meta.ai/v1",
            "https://api.meta.ai:8443/v1",
            "not a url",
        ] {
            assert_eq!(muse_api_origin(rejected), None, "{rejected}");
        }
    }

    #[test]
    fn import_accepts_auth_json_and_bundle_and_rejects_key_only_files() {
        let expected = MuseImportedGrant {
            access_token: "oauth-test".to_owned(),
            refresh_token: Some("refresh-test".to_owned()),
        };
        let auth_json = json!({"schema_version": 1, "providers": {"meta": {
            "access_token": "oauth-test", "refresh_token": "refresh-test",
            "expires_at": 1, "api_key": "LLM_1_test", "mechanism": "oauth"
        }}});
        let bundle = json!({"access_token": "oauth-test", "refresh_token": "refresh-test"});
        assert_eq!(parse_muse_import(&auth_json), Ok(expected.clone()));
        assert_eq!(parse_muse_import(&bundle), Ok(expected));
        assert_eq!(
            parse_muse_import(&json!({"providers": {"meta": {"api_key": "LLM_1_test"}}})),
            Err(MuseImportError::ApiKeyOnly)
        );
        for missing in [
            json!({"providers": {}}),
            json!({}),
            json!({"access_token": " "}),
        ] {
            assert_eq!(
                parse_muse_import(&missing),
                Err(MuseImportError::MissingAccessToken)
            );
        }
    }
}
