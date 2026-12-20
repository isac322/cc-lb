use crate::minter::{
    MAX_RESPONSE_BYTES, MintError, MintedCredential, TokenEndpoint, TokenRequest, TokenResponse,
    TokenTransport,
};
use serde_json::{Value, json};
use std::future::Future;
use std::sync::Arc;
use zeroize::Zeroizing;

pub const GOOGLE_TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
pub const CLOUD_PLATFORM_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";

pub fn form_urlencoded(fields: &[(&str, &str)]) -> Vec<u8> {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in fields {
        serializer.append_pair(key, value);
    }
    serializer.finish().into_bytes()
}

pub fn parse_google_token_response(
    response: TokenResponse,
    now: u64,
    impersonation: bool,
) -> Result<MintedCredential, MintError> {
    let kind = if impersonation {
        GoogleTokenResponseKind::Iam
    } else {
        GoogleTokenResponseKind::OAuth
    };
    parse_google_token_response_inner(response, now, kind)
}

/// Parses an STS token exchange, retaining exact OAuth errors on 400, 401, and 403.
pub fn parse_google_sts_token_response(
    response: TokenResponse,
    now: u64,
) -> Result<MintedCredential, MintError> {
    parse_google_token_response_inner(response, now, GoogleTokenResponseKind::Sts)
}

enum GoogleTokenResponseKind {
    OAuth,
    Iam,
    Sts,
}

fn parse_google_token_response_inner(
    response: TokenResponse,
    now: u64,
    kind: GoogleTokenResponseKind,
) -> Result<MintedCredential, MintError> {
    let impersonation = matches!(kind, GoogleTokenResponseKind::Iam);
    let sts = matches!(kind, GoogleTokenResponseKind::Sts);
    if response.body.len() > MAX_RESPONSE_BYTES {
        return Err(MintError::ResponseTooLarge);
    }
    let value = serde_json::from_slice::<Value>(&response.body);
    if response.status == 400 || (sts && matches!(response.status, 401 | 403)) {
        let code = value
            .as_ref()
            .ok()
            .and_then(|v| v.get("error"))
            .and_then(Value::as_str);
        let error = match code {
            Some("invalid_grant") => {
                let response_time = response
                    .headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case("date"))
                    .and_then(|(_, value)| chrono::DateTime::parse_from_rfc2822(value).ok())
                    .map(|value| value.timestamp());
                if response_time.is_some_and(|value| {
                    (value - i64::try_from(now).unwrap_or(i64::MAX)).unsigned_abs() > 30
                }) {
                    MintError::InvalidGrantClockSkew
                } else {
                    MintError::InvalidGrant
                }
            }
            Some("invalid_client") => MintError::InvalidClient,
            Some("unauthorized_client") => MintError::UnauthorizedClient,
            Some("unsupported_grant_type") if sts => MintError::UnsupportedGrantType,
            Some("invalid_scope") => MintError::InvalidScope,
            _ => match response.status {
                401 => MintError::Unauthorized,
                403 => MintError::PermissionDenied,
                _ if value.is_err() => MintError::MalformedResponse,
                _ => MintError::Transport,
            },
        };
        return Err(error);
    }
    let value = value.map_err(|_| MintError::MalformedResponse)?;
    if response.status == 401 {
        return Err(if impersonation {
            MintError::IamUnauthorized
        } else {
            MintError::Unauthorized
        });
    }
    if response.status == 403 {
        return Err(MintError::PermissionDenied);
    }
    if !(200..300).contains(&response.status) {
        return Err(MintError::Transport);
    }
    let token = value
        .get(if impersonation {
            "accessToken"
        } else {
            "access_token"
        })
        .and_then(Value::as_str)
        .ok_or(MintError::InvalidAccessToken)?;
    if token.is_empty() || http::HeaderValue::from_str(&format!("Bearer {token}")).is_err() {
        return Err(MintError::InvalidAccessToken);
    }
    let expires_at_unix = if impersonation {
        let expire = value
            .get("expireTime")
            .and_then(Value::as_str)
            .ok_or(MintError::InvalidExpiry)?;
        let expire = chrono::DateTime::parse_from_rfc3339(expire)
            .map_err(|_| MintError::InvalidExpiry)?
            .timestamp();
        let provider_now = response
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("date"))
            .and_then(|(_, v)| chrono::DateTime::parse_from_rfc2822(v).ok())
            .map(|v| v.timestamp())
            .unwrap_or(now as i64);
        if expire <= provider_now {
            return Err(MintError::InvalidExpiry);
        }
        now.saturating_add((expire - provider_now) as u64)
    } else {
        let token_type = value
            .get("token_type")
            .and_then(Value::as_str)
            .ok_or(MintError::InvalidTokenType)?;
        if !token_type.eq_ignore_ascii_case("bearer") {
            return Err(MintError::InvalidTokenType);
        }
        let expires = value
            .get("expires_in")
            .and_then(Value::as_i64)
            .ok_or(MintError::InvalidExpiry)?;
        if expires <= 0 {
            return Err(MintError::InvalidExpiry);
        }
        now.saturating_add(expires as u64)
    };
    Ok(MintedCredential {
        secret: Zeroizing::new(token.to_owned()),
        expires_at_unix,
        quota_project: None,
        anthropic_grant: None,
        openai_grant: None,
    })
}

/// Calls IAM Credentials `:generateAccessToken` using `mint_source` to obtain the
/// caller bearer credential, retrying once on HTTP 401 with a freshly minted source token.
/// `E` can distinguish IAM errors (converted from `MintError`) from source errors.
pub async fn generate_iam_access_token<F, Fut, E>(
    transport: &Arc<dyn TokenTransport>,
    target_email: &str,
    delegates: &[String],
    scope: &[&str],
    quota_project: Option<&str>,
    now: u64,
    mut mint_source: F,
) -> Result<MintedCredential, E>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<MintedCredential, E>>,
    E: From<MintError>,
{
    let mut source_token = mint_source().await?;
    let body = serde_json::to_vec(&json!({
        "delegates": delegates,
        "scope": scope,
        "lifetime": "3600s",
    }))
    .map_err(|_| MintError::MalformedResponse)?;
    let mut headers = Vec::with_capacity(2);
    headers.push((
        "authorization".to_owned(),
        format!("Bearer {}", source_token.secret.as_str()),
    ));
    if let Some(quota) = quota_project {
        headers.push(("x-goog-user-project".to_owned(), quota.to_owned()));
    }
    let endpoint = TokenEndpoint::IamGenerateAccessToken {
        email: target_email.to_owned(),
    };
    let first = transport
        .post(
            endpoint.clone(),
            TokenRequest {
                body: body.clone(),
                content_type: "application/json",
                headers: headers.clone(),
            },
        )
        .await
        .map_err(|_| MintError::Transport)?;
    let response = if first.status == 401 {
        source_token = mint_source().await?;
        headers[0] = (
            "authorization".to_owned(),
            format!("Bearer {}", source_token.secret.as_str()),
        );
        transport
            .post(
                endpoint,
                TokenRequest {
                    body,
                    content_type: "application/json",
                    headers,
                },
            )
            .await
            .map_err(|_| MintError::Transport)?
    } else {
        first
    };
    if response.status == 401 {
        return Err(MintError::IamUnauthorized.into());
    }
    parse_google_token_response(response, now, true).map_err(E::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minter::TransportError;
    use async_trait::async_trait;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct FakeTransport {
        responses: Mutex<VecDeque<TokenResponse>>,
        calls: Mutex<Vec<(TokenEndpoint, TokenRequest)>>,
    }

    #[async_trait]
    impl TokenTransport for FakeTransport {
        async fn post(
            &self,
            endpoint: TokenEndpoint,
            request: TokenRequest,
        ) -> Result<TokenResponse, TransportError> {
            self.calls
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((endpoint, request));
            self.responses
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front()
                .ok_or(TransportError::Network)
        }
    }

    #[tokio::test]
    async fn iam_impersonation_retries_once_on_401_with_fresh_source_token() {
        let transport: Arc<dyn TokenTransport> = Arc::new(FakeTransport {
            responses: Mutex::new(VecDeque::from([
                TokenResponse {
                    status: 401,
                    headers: vec![],
                    body: br#"{"error":{"message":"stale"}}"#.to_vec(),
                },
                TokenResponse {
                    status: 200,
                    headers: vec![],
                    body: br#"{"accessToken":"impersonated-secret","expireTime":"2030-01-01T00:00:00Z"}"#
                        .to_vec(),
                },
            ])),
            calls: Mutex::new(Vec::new()),
        });
        let mut mint_calls = 0usize;
        let result = generate_iam_access_token(
            &transport,
            "target@project.iam.gserviceaccount.com",
            &[],
            &[CLOUD_PLATFORM_SCOPE],
            Some("quota-proj"),
            1_700_000_000,
            || {
                mint_calls += 1;
                let secret = format!("src-{mint_calls}");
                async move {
                    Ok::<_, MintError>(MintedCredential {
                        secret: Zeroizing::new(secret),
                        expires_at_unix: 1_700_003_600,
                        quota_project: None,
                        anthropic_grant: None,
                        openai_grant: None,
                    })
                }
            },
        )
        .await
        .expect("iam token");

        assert_eq!(mint_calls, 2);
        assert_eq!(result.secret.as_str(), "impersonated-secret");
    }

    #[test]
    fn google_token_response_detects_clock_skew_invalid_grant() {
        let response = TokenResponse {
            status: 400,
            headers: vec![(
                "Date".to_owned(),
                "Tue, 14 Nov 2023 22:25:00 GMT".to_owned(),
            )],
            body: br#"{"error":"invalid_grant"}"#.to_vec(),
        };
        let err =
            parse_google_token_response(response, 1_700_000_000, false).expect_err("clock skew");
        assert_eq!(err, MintError::InvalidGrantClockSkew);
    }
}
