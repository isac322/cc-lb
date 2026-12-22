//! Muse Code key exchange, called only by admin and background workers.

use std::{sync::LazyLock, time::Duration};

use cc_lb_oauth_protocol::{MUSE_KEY_EXCHANGE_API_VERSION, MuseKeyExchange};
use reqwest::StatusCode;
use thiserror::Error;

const MAX_BODY_BYTES: usize = 64 * 1024;
/// cc-lb identifies itself here; it never presents itself as Muse Code.
const USER_AGENT: &str = concat!("cc-lb/", env!("CARGO_PKG_VERSION"));

static CLIENT: LazyLock<Result<reqwest::Client, reqwest::Error>> = LazyLock::new(|| {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .user_agent(USER_AGENT)
        .build()
});

/// Carries no response text, so it is safe to log and return.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum MuseExchangeError {
    #[error("Muse key exchange returned {0}")]
    Status(StatusCode),
    #[error("Muse key exchange could not be reached")]
    Transport,
    #[error("Muse key exchange returned no usable API key")]
    InvalidBody,
    #[error("Muse key exchange returned an untrusted API origin")]
    UntrustedOrigin,
}

/// Exchanges an OAuth access token for the account's API key, plan, and usage.
/// The call is idempotent: Meta normally returns the key it issued before.
pub async fn exchange_muse_key(
    endpoint: &str,
    access_token: &str,
) -> Result<MuseKeyExchange, MuseExchangeError> {
    let client = CLIENT.as_ref().map_err(|_| MuseExchangeError::Transport)?;
    let mut response = client
        .post(endpoint)
        .bearer_auth(access_token)
        .header("x-api-version", MUSE_KEY_EXCHANGE_API_VERSION)
        .json(&serde_json::json!({ "onboard": false }))
        .send()
        .await
        .map_err(|_| MuseExchangeError::Transport)?;
    if !response.status().is_success() {
        return Err(MuseExchangeError::Status(response.status()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| MuseExchangeError::Transport)?
    {
        if chunk.len() > MAX_BODY_BYTES - body.len() {
            return Err(MuseExchangeError::InvalidBody);
        }
        body.extend_from_slice(&chunk);
    }
    let exchange: MuseKeyExchange =
        serde_json::from_slice(&body).map_err(|_| MuseExchangeError::InvalidBody)?;
    // A key that cannot be a header value could never sign a request.
    if exchange.api_key.is_empty() || !exchange.api_key.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(MuseExchangeError::InvalidBody);
    }
    if exchange.api_origin().is_none() {
        return Err(MuseExchangeError::UntrustedOrigin);
    }
    Ok(exchange)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::HeaderMap, routing::post};
    use serde_json::{Value, json};

    async fn serve(status: StatusCode, body: Value) -> String {
        let handler = move |headers: HeaderMap, Json(request): Json<Value>| {
            let body = body.clone();
            async move {
                assert_eq!(headers["authorization"], "Bearer oauth-test");
                assert_eq!(headers["x-api-version"], "1.0.0");
                assert!(
                    headers["user-agent"]
                        .to_str()
                        .expect("ascii")
                        .starts_with("cc-lb/")
                );
                assert!(!headers.contains_key("x-client-id"));
                assert_eq!(request, json!({"onboard": false}));
                (status, Json(body))
            }
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let address = listener.local_addr().expect("address");
        tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/key", post(handler)))
                .await
                .expect("serve");
        });
        format!("http://{address}/key")
    }

    #[tokio::test]
    async fn exchange_returns_the_key_or_a_secret_free_error() {
        let ok = serve(
            StatusCode::OK,
            json!({"api_key": "LLM_1_test", "base_url": "https://api.meta.ai/v1"}),
        )
        .await;
        let exchange = exchange_muse_key(&ok, "oauth-test")
            .await
            .expect("exchange");
        assert_eq!(exchange.api_key, "LLM_1_test");

        for (status, body, expected) in [
            (
                StatusCode::UNAUTHORIZED,
                json!({"detail": "oauth-test"}),
                MuseExchangeError::Status(StatusCode::UNAUTHORIZED),
            ),
            (
                StatusCode::OK,
                json!({"api_key": "LLM_1_test", "base_url": "https://attacker.example/v1"}),
                MuseExchangeError::UntrustedOrigin,
            ),
            (
                StatusCode::OK,
                json!({"base_url": "https://api.meta.ai/v1", "require_payment": true}),
                MuseExchangeError::InvalidBody,
            ),
            (
                StatusCode::OK,
                json!({"api_key": "LLM 1\ntest", "base_url": "https://api.meta.ai/v1"}),
                MuseExchangeError::InvalidBody,
            ),
        ] {
            let endpoint = serve(status, body).await;
            let error = exchange_muse_key(&endpoint, "oauth-test")
                .await
                .expect_err("rejected");
            assert_eq!(error, expected);
            let rendered = format!("{error} {error:?}");
            assert!(!rendered.contains("oauth-test") && !rendered.contains("LLM_1_test"));
        }
    }
}
