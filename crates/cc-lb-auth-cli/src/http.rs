use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use ureq::Agent;
use ureq::tls::{TlsConfig, TlsProvider};

use crate::config::ProfileConfig;
use crate::{AuthCliError, Result};

pub const MAX_HTTP_RESPONSE_BYTES: usize = 64 * 1024;
const JWT_BEARER_GRANT: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";

#[derive(Debug, Deserialize)]
struct TokenExchangeRawResponse {
    access_token: String,
    token_type: String,
    expires_in: u64,
}

#[derive(Debug, Deserialize)]
struct SanitizedOAuthError {
    error: Option<String>,
    error_description: Option<String>,
}

pub struct ProxyTokenExchange {
    pub access_token: SecretString,
    pub expires_in: u64,
}

pub fn build_agent() -> Agent {
    let tls_config = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();

    Agent::config_builder()
        .tls_config(tls_config)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

pub fn read_bounded_response(
    mut response: ureq::http::Response<ureq::Body>,
) -> Result<(u16, Vec<u8>)> {
    let status = response.status().as_u16();
    if (300..400).contains(&status) {
        return Err(AuthCliError::Security(format!(
            "refusing HTTP {status} redirect response"
        )));
    }
    let mut reader = response
        .body_mut()
        .as_reader()
        .take((MAX_HTTP_RESPONSE_BYTES as u64).saturating_add(1));
    let mut buf = Vec::new();
    reader
        .read_to_end(&mut buf)
        .map_err(|e| AuthCliError::Http(format!("failed reading HTTP response: {e}")))?;
    if buf.len() > MAX_HTTP_RESPONSE_BYTES {
        return Err(AuthCliError::Protocol(format!(
            "HTTP response exceeded {MAX_HTTP_RESPONSE_BYTES} byte cap"
        )));
    }
    Ok((status, buf))
}

pub fn get_json_bytes(agent: &Agent, url: &str) -> Result<(u16, Vec<u8>)> {
    let response = agent
        .get(url)
        .header("Accept", "application/json")
        .call()
        .map_err(map_ureq_error)?;
    read_bounded_response(response)
}

pub fn post_form_bytes(agent: &Agent, url: &str, form: &[(&str, &str)]) -> Result<(u16, Vec<u8>)> {
    let response = agent
        .post(url)
        .header("Accept", "application/json")
        .send_form(form.iter().copied())
        .map_err(map_ureq_error)?;
    read_bounded_response(response)
}

pub fn exchange_proxy_token(
    agent: &Agent,
    assertion: &SecretString,
    profile: &ProfileConfig,
) -> Result<ProxyTokenExchange> {
    let mut payload = serde_json::Map::new();
    payload.insert(
        "grant_type".to_owned(),
        serde_json::Value::String(JWT_BEARER_GRANT.to_owned()),
    );
    payload.insert(
        "assertion".to_owned(),
        serde_json::Value::String(assertion.expose_secret().to_owned()),
    );
    if let Some(rule_id) = &profile.federation_rule_id {
        payload.insert(
            "federation_rule_id".to_owned(),
            serde_json::Value::String(rule_id.clone()),
        );
    }
    if let Some(org_id) = &profile.organization_id {
        payload.insert(
            "organization_id".to_owned(),
            serde_json::Value::String(org_id.clone()),
        );
    }
    if let Some(sa_id) = &profile.service_account_id {
        payload.insert(
            "service_account_id".to_owned(),
            serde_json::Value::String(sa_id.clone()),
        );
    }
    if let Some(ws_id) = &profile.workspace_id {
        payload.insert(
            "workspace_id".to_owned(),
            serde_json::Value::String(ws_id.clone()),
        );
    }

    let body_value = serde_json::Value::Object(payload);
    let response = agent
        .post(&profile.token_endpoint)
        .header("Accept", "application/json")
        .send_json(body_value)
        .map_err(map_ureq_error)?;

    let (status, bytes) = read_bounded_response(response)?;
    if status != 200 {
        return Err(AuthCliError::Http(format_oauth_error(
            "proxy token exchange",
            status,
            &bytes,
        )));
    }

    let parsed: TokenExchangeRawResponse = serde_json::from_slice(&bytes)
        .map_err(|_| AuthCliError::Protocol("invalid JSON from proxy token endpoint".to_owned()))?;
    if !parsed.token_type.eq_ignore_ascii_case("Bearer") {
        return Err(AuthCliError::Protocol(format!(
            "unexpected token_type '{}'",
            parsed.token_type
        )));
    }
    if parsed.access_token.trim().is_empty() || parsed.expires_in == 0 {
        return Err(AuthCliError::Protocol(
            "proxy returned empty access_token or zero expires_in".to_owned(),
        ));
    }

    Ok(ProxyTokenExchange {
        access_token: SecretString::from(parsed.access_token),
        expires_in: parsed.expires_in,
    })
}

pub fn format_oauth_error(context: &str, status: u16, body: &[u8]) -> String {
    if let Ok(parsed) = serde_json::from_slice::<SanitizedOAuthError>(body) {
        if let Some(code) = parsed.error {
            if let Some(desc) = parsed.error_description {
                return format!("{context} failed (HTTP {status}: {code} - {desc})");
            }
            return format!("{context} failed (HTTP {status}: {code})");
        }
    }
    format!("{context} failed with HTTP {status}")
}

fn map_ureq_error(err: ureq::Error) -> AuthCliError {
    match err {
        ureq::Error::RedirectFailed => {
            AuthCliError::Security("HTTP redirect rejected by client policy".to_owned())
        }
        other => AuthCliError::Http(format!("request failed: {other}")),
    }
}
