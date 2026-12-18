//! Banked Codex rate-limit reset credits, using the provider's real protocol.
//!
//! Protocol: <https://github.com/openai/codex/blob/main/codex-rs/backend-client/src/client/rate_limit_resets.rs>
//! and its `types.rs`. Inventory is account-bound; `available_count` need not
//! equal the length of the provider's capped credit list. Unknown reset types
//! and statuses remain raw provider values, not inferred eligibility.
//!
//! Consume is dispatched once, with an explicitly selected credit. Transport,
//! timeout, cancellation, malformed success, and server errors can all leave
//! its outcome uncertain. A successful reset still requires a fresh usage
//! observation before callers can consider routing quota state updated.

use std::time::Duration;

use bytes::Bytes;
use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use http::{HeaderValue, Request};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::time::{Instant, timeout_at};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::anthropic_metadata::MetadataHttpClient;

const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const CONSUME_TIMEOUT: Duration = Duration::from_secs(25);
const REJECTION_DETAIL_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_RESPONSE_BODY_BYTES: usize = 1024 * 1024;
const MAX_REASON_BODY_BYTES: usize = 4 * 1024;
const MAX_REASON_BYTES: usize = 240;
const EPOCH_FENCE_PREFIX: &str = "pending:";

/// Recovery is deliberately longer than a consume and subsequent usage refresh.
pub const OPENAI_LIMIT_RESET_FENCE_RECOVERY_AFTER_MILLIS: u64 = 5 * 60 * 1_000;

/// MetaStore inventory key; no separate database table is needed.
pub fn openai_limit_reset_meta_key(upstream_id: Uuid) -> String {
    format!("openai_limit_reset:{upstream_id}")
}

/// Compare-and-put epoch key shared by inventory polling and consumption.
pub fn openai_limit_reset_epoch_meta_key(upstream_id: Uuid) -> String {
    format!("openai_limit_reset_epoch:{upstream_id}")
}

/// Fence consumption before dispatch, then settle only the owning attempt's fence.
pub fn openai_limit_reset_epoch_fence(attempt: Uuid, started_at_unix_millis: u64) -> String {
    format!("{EPOCH_FENCE_PREFIX}{attempt}:{started_at_unix_millis}")
}

/// Only well-formed pending fences may be recovered after the recovery interval.
pub fn openai_limit_reset_fence_started_at_millis(raw: &str) -> Option<u64> {
    let (attempt, started) = raw.strip_prefix(EPOCH_FENCE_PREFIX)?.split_once(':')?;
    Uuid::parse_str(attempt).ok()?;
    started.parse().ok()
}

/// `Some(None)` is an initial epoch, `Some(Some(_))` settled, and `None`
/// pending or malformed. Callers must fail closed on pending/malformed epochs.
pub fn settled_openai_limit_reset_epoch(raw: Option<&str>) -> Option<Option<Uuid>> {
    match raw {
        None => Some(None),
        Some(value) => Uuid::parse_str(value).ok().map(Some),
    }
}

/// A snapshot is servable only for this credential/account and a matching
/// settled epoch. Read the epoch before dispatching the inventory request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenAiLimitResetPollRecord {
    pub credential_fingerprint: u64,
    pub oauth_token_generation: u64,
    pub account_id: String,
    pub epoch: Option<Uuid>,
    pub observed_at_unix_millis: u64,
    /// `None` explicitly invalidates previously observed inventory on failure.
    pub inventory: Option<OpenAiLimitResetInventory>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenAiLimitResetInventory {
    /// Required even when empty; missing/malformed inventory is not zero credits.
    pub credits: Vec<OpenAiLimitResetCredit>,
    /// Provider total; the returned list may be capped.
    pub available_count: i64,
    /// Preserve provider applicability when present; missing means unknown.
    pub applicable_available_count: Option<i64>,
    /// Native reset windows observed with inventory, for display only.
    /// Historical records and the provider inventory can omit this field.
    #[serde(default)]
    pub manual_redemption: Option<OpenAiManualRedemption>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenAiLimitResetCredit {
    pub id: String,
    pub reset_type: String,
    /// Provider eligibility for this plan. Missing means unknown, not permission.
    pub is_supported_by_plan: Option<bool>,
    pub status: String,
    pub granted_at: String,
    pub expires_at: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenAiManualRedemption {
    pub windows: Vec<OpenAiResetWindow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenAiResetWindow {
    pub window: String,
    pub used_percent: Option<serde_json::Number>,
    pub resets_at_unix_secs: Option<u64>,
    pub duration_seconds: Option<u64>,
}

/// Observe the provider's native main windows without deciding redemption
/// eligibility. Additional model and feature quotas are not part of this view.
pub fn openai_reset_window_observation(
    usage: &serde_json::Value,
    now_unix_secs: u64,
) -> OpenAiManualRedemption {
    let mut windows = Vec::<OpenAiResetWindow>::new();
    if let Some(rate_limit) = usage.get("rate_limit") {
        for key in ["primary_window", "secondary_window"] {
            let Some(raw) = rate_limit.get(key) else {
                continue;
            };
            let duration = raw
                .get("limit_window_seconds")
                .and_then(serde_json::Value::as_u64);
            let name = match duration {
                Some(18_000) => "5h",
                Some(604_800) => "7d",
                Some(2_419_200 | 2_505_600 | 2_592_000 | 2_678_400) => "monthly",
                _ => continue,
            };
            let resets_at_unix_secs = raw.get("reset_at").and_then(serde_json::Value::as_u64);
            if let Some(duplicate) = windows.iter_mut().find(|window| window.window == name) {
                duplicate.used_percent = None;
                if duplicate.resets_at_unix_secs != resets_at_unix_secs {
                    duplicate.resets_at_unix_secs = None;
                }
                continue;
            }
            let used_percent = resets_at_unix_secs
                .filter(|reset| *reset > now_unix_secs)
                .and_then(|_| raw.get("used_percent"))
                .and_then(serde_json::Value::as_number)
                .filter(|number| {
                    number
                        .as_f64()
                        .is_some_and(|used| (0.0..=100.0).contains(&used))
                })
                .cloned();
            windows.push(OpenAiResetWindow {
                window: name.to_owned(),
                used_percent,
                resets_at_unix_secs,
                duration_seconds: duration,
            });
        }
    }
    OpenAiManualRedemption { windows }
}

/// Borrowed request identity. Deliberately not `Debug`: contains a bearer token.
#[derive(Clone, Copy)]
pub struct OpenAiLimitResetAuth<'a> {
    pub access_token: &'a str,
    pub account_id: &'a str,
    pub user_agent: &'a str,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct OpenAiLimitResetConsumeRequest<'a> {
    pub redeem_request_id: &'a str,
    /// Required selection: never substitute a different credit or omit this ID.
    pub credit_id: &'a str,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OpenAiLimitResetConsumeOutcome {
    Reset,
    NothingToReset,
    NoCredit,
    AlreadyRedeemed,
}

/// The raw snake-case provider code, not an invented success/rejection boolean.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OpenAiLimitResetConsumeResult {
    pub code: OpenAiLimitResetConsumeOutcome,
    pub windows_reset: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Deserialize)]
struct ConsumeResponse {
    code: OpenAiLimitResetConsumeOutcome,
    windows_reset: Option<i64>,
}

#[derive(Debug, Error)]
pub enum OpenAiLimitResetError {
    /// DNS/connect/TLS failure: the request did not reach the provider.
    #[error("provider connect failed: {0}")]
    Connect(String),
    #[error("provider transport failed: {0}")]
    Transport(String),
    #[error("provider request timed out")]
    Timeout,
    #[error("provider request cancelled")]
    Cancelled,
    #[error("provider returned status {0}")]
    ProviderStatus(u16),
    #[error("provider rejected limit reset (HTTP {status})")]
    Rejected { status: u16, reason: Option<String> },
    /// Includes unknown consume codes: never report those as definite rejection.
    #[error("provider response malformed: {0}")]
    Parse(String),
    #[error("provider request build failed: {0}")]
    Request(String),
}

impl OpenAiLimitResetError {
    /// A 4xx rejects the request; 5xx and unreadable/lost replies may have
    /// consumed the credit. Never retry consumption based on this distinction.
    pub fn consume_outcome_is_uncertain(&self) -> bool {
        match self {
            Self::Connect(_) | Self::Request(_) | Self::Rejected { .. } => false,
            Self::ProviderStatus(status) => !(400..500).contains(status),
            Self::Transport(_) | Self::Timeout | Self::Cancelled | Self::Parse(_) => true,
        }
    }
}

/// Uses the same base URL semantics as the scheduler's Codex usage request:
/// configured `/backend-api/codex` becomes `/backend-api/wham`, while custom
/// Codex API gateways retain their prefix and use `/api/codex`.
pub fn openai_limit_reset_credits_url(base_url: &Url) -> Url {
    let mut url = base_url.clone();
    let base_path = base_url.path().trim_end_matches('/');
    let backend_path = base_path.strip_suffix("/codex").unwrap_or(base_path);
    let path = if backend_path.contains("/backend-api") {
        format!("{backend_path}/wham/rate-limit-reset-credits")
    } else if matches!(url.host_str(), Some("chatgpt.com" | "chat.openai.com")) {
        format!("{backend_path}/backend-api/wham/rate-limit-reset-credits")
    } else {
        format!("{base_path}/api/codex/rate-limit-reset-credits")
    };
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    url
}

pub async fn list_openai_limit_reset_credits(
    client: &MetadataHttpClient,
    base_url: &Url,
    auth: OpenAiLimitResetAuth<'_>,
    cancel: &CancellationToken,
) -> Result<OpenAiLimitResetInventory, OpenAiLimitResetError> {
    let url = openai_limit_reset_credits_url(base_url);
    let body = send_request(client, &url, auth, None, cancel).await?;
    serde_json::from_slice(&body).map_err(|error| OpenAiLimitResetError::Parse(error.to_string()))
}

/// Dispatches exactly once. A reset response confirms the provider operation,
/// not that the caller has refreshed its usage or routing cache.
pub async fn consume_openai_limit_reset_credit(
    client: &MetadataHttpClient,
    base_url: &Url,
    auth: OpenAiLimitResetAuth<'_>,
    request: OpenAiLimitResetConsumeRequest<'_>,
    cancel: &CancellationToken,
) -> Result<OpenAiLimitResetConsumeResult, OpenAiLimitResetError> {
    if request.credit_id.is_empty() || request.redeem_request_id.is_empty() {
        return Err(OpenAiLimitResetError::Request(
            "credit_id and redeem_request_id are required".to_owned(),
        ));
    }
    let mut url = openai_limit_reset_credits_url(base_url);
    url.set_path(&format!("{}/consume", url.path()));
    let body = send_request(client, &url, auth, Some(request), cancel).await?;
    let ConsumeResponse {
        code,
        windows_reset,
    } = serde_json::from_slice(&body)
        .map_err(|_| OpenAiLimitResetError::Parse("invalid consume result".to_owned()))?;
    let reason = match code {
        OpenAiLimitResetConsumeOutcome::NothingToReset
        | OpenAiLimitResetConsumeOutcome::NoCredit => provider_reason(&body, auth, request),
        OpenAiLimitResetConsumeOutcome::Reset | OpenAiLimitResetConsumeOutcome::AlreadyRedeemed => {
            None
        }
    };
    Ok(OpenAiLimitResetConsumeResult {
        code,
        windows_reset,
        reason,
    })
}

async fn send_request(
    client: &MetadataHttpClient,
    url: &Url,
    auth: OpenAiLimitResetAuth<'_>,
    consume: Option<OpenAiLimitResetConsumeRequest<'_>>,
    cancel: &CancellationToken,
) -> Result<Bytes, OpenAiLimitResetError> {
    if auth.account_id.is_empty() {
        return Err(OpenAiLimitResetError::Request(
            "bound account_id is required".to_owned(),
        ));
    }
    let (builder, body, timeout) = if let Some(consume) = consume {
        let body = serde_json::to_vec(&consume)
            .map_err(|error| OpenAiLimitResetError::Request(error.to_string()))?;
        (
            Request::post(url.as_str()).header(CONTENT_TYPE, "application/json"),
            Bytes::from(body),
            CONSUME_TIMEOUT,
        )
    } else {
        (Request::get(url.as_str()), Bytes::new(), FETCH_TIMEOUT)
    };
    let mut bearer = HeaderValue::from_str(&format!("Bearer {}", auth.access_token))
        .map_err(|error| OpenAiLimitResetError::Request(error.to_string()))?;
    bearer.set_sensitive(true);
    let mut account = HeaderValue::from_str(auth.account_id)
        .map_err(|error| OpenAiLimitResetError::Request(error.to_string()))?;
    account.set_sensitive(true);
    let request = builder
        .header(AUTHORIZATION, bearer)
        .header(USER_AGENT, auth.user_agent)
        .header("originator", "codex_cli_rs")
        .header("ChatGPT-Account-Id", account)
        .header(ACCEPT, "application/json")
        .body(Full::new(body))
        .map_err(|error| OpenAiLimitResetError::Request(error.to_string()))?;

    // One deadline bounds headers and body together; no retry, including for POST.
    let deadline = Instant::now() + timeout;
    let response = before_deadline(deadline, cancel, client.request(request))
        .await?
        .map_err(|error| {
            if error.is_connect() {
                OpenAiLimitResetError::Connect(error.to_string())
            } else {
                OpenAiLimitResetError::Transport(error.to_string())
            }
        })?;
    let status = response.status();
    if let Some(consume) = consume
        && status.is_client_error()
    {
        // Once the headers say 4xx, an unreadable body cannot make the outcome uncertain.
        // The optional detail must not hold the claim open for the entire consume timeout.
        let detail_deadline = deadline.min(Instant::now() + REJECTION_DETAIL_TIMEOUT);
        let reason = before_deadline(
            detail_deadline,
            cancel,
            Limited::new(response.into_body(), MAX_REASON_BODY_BYTES).collect(),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|body| provider_reason(&body.to_bytes(), auth, consume));
        return Err(OpenAiLimitResetError::Rejected {
            status: status.as_u16(),
            reason,
        });
    }
    if !status.is_success() {
        return Err(OpenAiLimitResetError::ProviderStatus(status.as_u16()));
    }
    before_deadline(
        deadline,
        cancel,
        Limited::new(response.into_body(), MAX_RESPONSE_BODY_BYTES).collect(),
    )
    .await?
    .map(|body| body.to_bytes())
    .map_err(|error| {
        if error.downcast_ref::<LengthLimitError>().is_some() {
            OpenAiLimitResetError::Parse("provider response exceeded size limit".to_owned())
        } else {
            OpenAiLimitResetError::Transport(error.to_string())
        }
    })
}

async fn before_deadline<T>(
    deadline: Instant,
    cancel: &CancellationToken,
    future: impl Future<Output = T>,
) -> Result<T, OpenAiLimitResetError> {
    tokio::select! {
        _ = cancel.cancelled() => Err(OpenAiLimitResetError::Cancelled),
        result = timeout_at(deadline, future) => {
            result.map_err(|_| OpenAiLimitResetError::Timeout)
        }
    }
}

fn provider_reason(
    body: &[u8],
    auth: OpenAiLimitResetAuth<'_>,
    request: OpenAiLimitResetConsumeRequest<'_>,
) -> Option<String> {
    if body.len() > MAX_REASON_BODY_BYTES {
        return None;
    }
    let envelope: serde_json::Value = serde_json::from_slice(body).ok()?;
    let error = envelope.get("error");
    let detail = envelope.get("detail");
    [
        error.and_then(|error| error.get("message")),
        error.and_then(|error| error.get("detail")),
        detail.and_then(|detail| detail.get("message")),
        detail,
        envelope.get("message"),
        envelope.get("reason"),
        error,
    ]
    .into_iter()
    .flatten()
    .filter_map(serde_json::Value::as_str)
    .find_map(|text| safe_reason(text, auth, request))
    .map(str::to_owned)
}

fn safe_reason<'a>(
    text: &'a str,
    auth: OpenAiLimitResetAuth<'_>,
    request: OpenAiLimitResetConsumeRequest<'_>,
) -> Option<&'a str> {
    // Accept short plain prose only, not markup, links, structured data, or controls.
    if text.len() > MAX_REASON_BYTES
        || !text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" .,;:!?()'-+%".contains(&byte))
        || text.as_bytes().windows(3).any(
            |part| matches!(part, [b'%', a, b] if a.is_ascii_hexdigit() && b.is_ascii_hexdigit()),
        )
    {
        return None;
    }
    let text = text.trim();
    if text.is_empty() || !text.bytes().any(|byte| byte.is_ascii_alphabetic()) {
        return None;
    }
    // Reject echoes of request data, including recognizable fragments of the bearer token.
    for value in [
        auth.access_token,
        auth.account_id,
        auth.user_agent,
        request.credit_id,
        request.redeem_request_id,
    ] {
        if !value.is_empty()
            && (text
                .as_bytes()
                .windows(value.len())
                .any(|part| part.eq_ignore_ascii_case(value.as_bytes()))
                || matches!(
                    cc_lb_upstream::scrub_secret(value, text),
                    std::borrow::Cow::Owned(_)
                ))
        {
            return None;
        }
    }
    let lowercase = text.to_ascii_lowercase();
    if [
        "authorization",
        "bearer ",
        "account id",
        "account-id",
        "account:",
        "request id",
        "credit id",
        "access token",
        "refresh token",
        "session token",
        "api key",
        "secret:",
        "token:",
    ]
    .into_iter()
    .any(|marker| lowercase.contains(marker))
        || lowercase
            .split(|character: char| !character.is_ascii_alphanumeric() && character != '-')
            .any(|word| {
                word.len() >= 24
                    || ["sk-", "acct-", "account-", "user-", "org-", "eyj"]
                        .into_iter()
                        .any(|prefix| word.starts_with(prefix))
                    || word
                        .as_bytes()
                        .windows(8)
                        .any(|part| part.iter().all(u8::is_ascii_digit))
            })
    {
        return None;
    }
    Some(text)
}
