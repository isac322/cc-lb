//! Synthetic inference that re-checks an upstream stopped for billing.
//!
//! The request is the smallest billable call the provider accepts for the
//! rejected model: a fixed one-word prompt, the provider's minimum output
//! cap, and `store: false` where the endpoint persists responses by default.
//! It never carries customer input. Metadata endpoints such as model lists or
//! token counts are not billed inference, so their result says nothing about
//! credit; only a provider-native inference success with metered input does.
//!
//! The request uses the upstream's base URL and credential headers, with a
//! fresh token for WIF. The HTTP client never follows redirects. Each send
//! reads a bounded body under the per-probe deadline without transport retry.
//!
//! A retired, unsupported, or missing model would otherwise keep the stop
//! forever. Only when the model is missing or unsafe, or the provider
//! definitively says the model does not exist, the probe lists the provider's
//! models once and makes one inference with a low-cost text model other than
//! the rejected one. A Vertex model is first tried in the other locations that
//! the upstream allows. Billing, credential, transient, and ambiguous responses
//! never cause a second inference. Each send and WIF mint has a 10-second
//! deadline. Together they have 30 seconds within the 60-second lease.
//!
//! Muse is the exception: a pasted key may belong to a subscription, which
//! serves only the Muse Code client, so its probe never sends inference. The
//! free model list confirms the key, and the next client request tests billing.

use bytes::Bytes;
use cc_lb_aead::AeadService;
use cc_lb_control::anthropic_api_key::{AnthropicOrgApi, resolve_api_key};
use cc_lb_control::api_key_stop::classify_value_for_upstream;
use cc_lb_credential_runtime::{CredentialMinter, FailurePolicy};
use cc_lb_domain::{ANTHROPIC_WORKSPACE_ID_HEADER, CredentialMode};
use cc_lb_storage_api::{
    ApiKeyStopReason, UpstreamKind, UpstreamRecord, credential_failure_is_terminal_for_mode,
};
use cc_lb_vertex_rewrite::{VertexRoute, build_url, model_id};
use http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use serde::Deserialize;
use serde_json::json;
use url::Url;

use crate::dynamic_view_builder::CredentialRuntime;

/// What one probe proved about a billing-stopped upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProbeResult {
    /// The provider served and metered the inference.
    Recovered,
    /// The provider rejected the stored key itself.
    Invalid,
    /// The token exchange proved that the federation configuration must change.
    WifTerminal(&'static str),
    /// The provider still refuses for credit or billing.
    Billing {
        reset: Option<chrono::DateTime<chrono::Utc>>,
    },
    /// Nothing was proven: no request, transport failure, redirect, an
    /// unclassified rejection, or a success without metered usage.
    Inconclusive,
}

/// Fixed probe input. Never derived from traffic.
const PROMPT: &str = "ping";
/// Smallest output cap OpenAI Responses accepts.
const OPENAI_MIN_OUTPUT_TOKENS: u32 = 16;
const ANTHROPIC_VERSION: &str = "2023-06-01";
const MAX_MODEL_BYTES: usize = 256;

/// Probes `record`'s stored key with `model`, falling back once to a
/// discovered model when `model` is unusable.
pub(super) async fn check(
    api: &AnthropicOrgApi,
    aead: &AeadService,
    record: &UpstreamRecord,
    model: &str,
) -> ProbeResult {
    let Some(target) = Target::new(aead, record) else {
        return ProbeResult::Inconclusive;
    };
    tokio::time::timeout(api.limits().per_probe * 3, probe(api, target, model))
        .await
        .ok()
        .flatten()
        .unwrap_or(ProbeResult::Inconclusive)
}

pub(super) fn wif_is_terminal(record: &UpstreamRecord) -> bool {
    record.credential_mode == CredentialMode::Wif
        && credential_failure_is_terminal_for_mode(
            record.kind,
            record.credential_mode,
            record.last_apply_error.as_deref(),
        )
}

pub(super) async fn check_wif(
    api: &AnthropicOrgApi,
    runtime: &CredentialRuntime,
    record: &UpstreamRecord,
    model: &str,
) -> ProbeResult {
    if cc_lb_wif_runtime::validate_wif_base_url(
        record.kind,
        record.base_url.as_ref(),
        &runtime.wif_config.allowed_upstream_hosts,
    )
    .is_err()
    {
        return ProbeResult::Inconclusive;
    }
    let Some(config) = &record.wif_config else {
        return ProbeResult::Inconclusive;
    };
    let Ok(minter) = cc_lb_wif_runtime::build_two_stage_minter(
        record.kind,
        config,
        &runtime.wif_config,
        runtime.wif_stage1_transport.clone(),
        runtime.wif_stage2_transport.clone(),
    ) else {
        return ProbeResult::Inconclusive;
    };
    check_wif_with_minter(api, &minter, record, model).await
}

async fn check_wif_with_minter(
    api: &AnthropicOrgApi,
    minter: &dyn CredentialMinter,
    record: &UpstreamRecord,
    model: &str,
) -> ProbeResult {
    if record.credential_mode != CredentialMode::Wif
        || !record.kind.supports_wif()
        || !record.enabled
        || record.deleted_at_unix_secs.is_some()
        || wif_is_terminal(record)
    {
        return ProbeResult::Inconclusive;
    }

    let per_probe = api.limits().per_probe;
    let check = async {
        let minted = match tokio::time::timeout(per_probe, minter.mint()).await {
            Ok(Ok(token)) => token,
            Ok(Err(error)) => {
                return error
                    .terminal_reason_with(FailurePolicy::Wif)
                    .map_or(ProbeResult::Inconclusive, ProbeResult::WifTerminal);
            }
            Err(_) => return ProbeResult::Inconclusive,
        };
        let quota_project = match record.kind {
            UpstreamKind::GeminiApiKey => minter.quota_project(),
            UpstreamKind::VertexCredential => minter
                .quota_project()
                .or(record.vertex_quota_project_id.as_deref()),
            _ => None,
        };
        let Some(target) = Target::bearer(record, &minted.secret, quota_project) else {
            return ProbeResult::Inconclusive;
        };
        drop(minted);
        probe(api, target, model)
            .await
            .unwrap_or(ProbeResult::Inconclusive)
    };
    tokio::time::timeout(per_probe * 3, check)
        .await
        .unwrap_or(ProbeResult::Inconclusive)
}

async fn probe(api: &AnthropicOrgApi, target: Target<'_>, model: &str) -> Option<ProbeResult> {
    let record = target.record;
    if record.kind == UpstreamKind::MuseApiKey {
        let (status, body) = send(api, target.discovery()?).await?;
        return Some(muse_key_verdict(record, status, &body));
    }
    if safe_model(record.kind, model) {
        let (status, body) = send(api, target.inference(model)?).await?;
        let result = verdict(record, status, &body);
        if result != ProbeResult::Inconclusive || !model_rejected(record.kind, status, &body) {
            return Some(result);
        }
        // Traffic may have used another allowed Vertex location for this model.
        let mut refused = refuses_vertex_model(&body, model);
        for location in record.vertex_location_choices().into_iter().skip(1) {
            if !refused {
                break;
            }
            let elsewhere = UpstreamRecord {
                vertex: Some(record.vertex.as_ref()?.at(location)?),
                ..record.clone()
            };
            let target = Target {
                record: &elsewhere,
                auth_name: target.auth_name,
                auth_value: target.auth_value.clone(),
                quota_project: target.quota_project.clone(),
            };
            let (status, body) = send(api, target.inference(model)?).await?;
            let result = verdict(record, status, &body);
            if result != ProbeResult::Inconclusive || !model_rejected(record.kind, status, &body) {
                return Some(result);
            }
            refused = refuses_vertex_model(&body, model);
        }
    }
    let (status, body) = send(api, target.discovery()?).await?;
    if !status.is_success() {
        return Some(verdict(record, status, &body));
    }
    let fallback = pick_model(record.kind, &body, model)?;
    let (status, body) = send(api, target.inference(&fallback)?).await?;
    Some(verdict(record, status, &body))
}

/// An eligible upstream with its credential header, applied as the signer
/// applies it.
struct Target<'a> {
    record: &'a UpstreamRecord,
    auth_name: &'static str,
    auth_value: HeaderValue,
    quota_project: Option<HeaderValue>,
}

impl<'a> Target<'a> {
    fn new(aead: &AeadService, record: &'a UpstreamRecord) -> Option<Self> {
        if !record.enabled
            || record.deleted_at_unix_secs.is_some()
            || record.credential_mode != CredentialMode::StoredSecret
        {
            return None;
        }
        let key = resolve_api_key(aead, record).ok()?;
        let (auth_name, value) = match record.kind {
            UpstreamKind::AnthropicApiKey => ("x-api-key", key.as_str().to_owned()),
            UpstreamKind::OpenaiApiKey | UpstreamKind::XaiApiKey | UpstreamKind::MuseApiKey => {
                (AUTHORIZATION.as_str(), format!("Bearer {}", key.as_str()))
            }
            UpstreamKind::GeminiApiKey | UpstreamKind::VertexApiKey => {
                ("x-goog-api-key", key.as_str().to_owned())
            }
            UpstreamKind::AnthropicOauth
            | UpstreamKind::OpenaiOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::VertexCredential
            | UpstreamKind::XaiOauth
            | UpstreamKind::MuseOauth => return None,
        };
        let mut auth_value = HeaderValue::from_str(&zeroize::Zeroizing::new(value)).ok()?;
        auth_value.set_sensitive(true);
        Some(Self {
            record,
            auth_name,
            auth_value,
            quota_project: None,
        })
    }

    fn bearer(
        record: &'a UpstreamRecord,
        token: &str,
        quota_project: Option<&str>,
    ) -> Option<Self> {
        let bearer = zeroize::Zeroizing::new(format!("Bearer {token}"));
        let mut auth_value = HeaderValue::from_str(&bearer).ok()?;
        auth_value.set_sensitive(true);
        Some(Self {
            record,
            auth_name: AUTHORIZATION.as_str(),
            auth_value,
            quota_project: quota_project.map(HeaderValue::from_str).transpose().ok()?,
        })
    }

    /// The base URL the request path would use. Vertex derives its endpoint
    /// from the target instead.
    fn url(&self, path: &str, query: Option<&str>) -> Option<Url> {
        let base = self
            .record
            .base_url
            .clone()
            .or_else(|| default_base_url(self.record.kind))?;
        Some(cc_lb_upstream::upstream_request_url(&base, path, query))
    }

    fn vertex_url(&self, route: VertexRoute, model: Option<&str>, query: &str) -> Option<Url> {
        let cfg = self.record.vertex.as_ref()?;
        build_url(cfg, self.record.base_url.as_ref(), route, model, query).ok()
    }

    fn inference(&self, model: &str) -> Option<Request<Full<Bytes>>> {
        if !safe_model(self.record.kind, model) {
            return None;
        }
        let (url, body) = match self.record.kind {
            UpstreamKind::AnthropicApiKey => (
                self.url("/v1/messages", None)?,
                json!({
                    "model": model,
                    "max_tokens": 1,
                    "messages": [{"role": "user", "content": PROMPT}],
                }),
            ),
            UpstreamKind::OpenaiApiKey => (
                self.url("/v1/responses", None)?,
                json!({
                    "model": model,
                    "input": PROMPT,
                    "max_output_tokens": OPENAI_MIN_OUTPUT_TOKENS,
                    "store": false,
                }),
            ),
            // xAI Chat Completions does not persist conversations, unlike its
            // Responses endpoint.
            UpstreamKind::XaiApiKey => (
                self.url("/v1/chat/completions", None)?,
                json!({
                    "model": model,
                    "max_completion_tokens": 1,
                    "messages": [{"role": "user", "content": PROMPT}],
                }),
            ),
            UpstreamKind::GeminiApiKey => {
                let id = model_id(model).ok()?;
                (
                    self.url(&format!("/v1beta/models/{id}:generateContent"), None)?,
                    gemini_body(),
                )
            }
            UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential => {
                let id = model_id(model).ok()?;
                (
                    self.vertex_url(VertexRoute::Generate, Some(id), "")?,
                    gemini_body(),
                )
            }
            _ => return None,
        };
        self.request(Method::POST, &url, Some(serde_json::to_vec(&body).ok()?))
    }

    /// The provider's free model list.
    fn discovery(&self) -> Option<Request<Full<Bytes>>> {
        let url = match self.record.kind {
            UpstreamKind::AnthropicApiKey => self.url("/v1/models", Some("limit=1000"))?,
            UpstreamKind::OpenaiApiKey | UpstreamKind::XaiApiKey | UpstreamKind::MuseApiKey => {
                self.url("/v1/models", None)?
            }
            UpstreamKind::GeminiApiKey => self.url("/v1beta/models", Some("pageSize=1000"))?,
            UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential => {
                self.vertex_url(VertexRoute::Models, None, "pageSize=1000")?
            }
            _ => return None,
        };
        self.request(Method::GET, &url, None)
    }

    fn request(
        &self,
        method: Method,
        url: &Url,
        body: Option<Vec<u8>>,
    ) -> Option<Request<Full<Bytes>>> {
        let mut builder = Request::builder()
            .method(method)
            .uri(url.as_str())
            .header(ACCEPT, "application/json")
            .header(self.auth_name, self.auth_value.clone());
        if let Some(quota_project) = &self.quota_project {
            builder = builder.header("x-goog-user-project", quota_project.clone());
        }
        if body.is_some() {
            builder = builder.header(CONTENT_TYPE, "application/json");
        }
        if self.record.kind == UpstreamKind::AnthropicApiKey {
            builder = builder.header("anthropic-version", ANTHROPIC_VERSION);
            if let Some(workspace) = self.record.workspace_id.as_deref() {
                builder = builder.header(
                    ANTHROPIC_WORKSPACE_ID_HEADER,
                    HeaderValue::from_str(workspace).ok()?,
                );
            }
        }
        builder
            .body(Full::new(body.map(Bytes::from).unwrap_or_default()))
            .ok()
    }
}

fn gemini_body() -> serde_json::Value {
    json!({
        "contents": [{"role": "user", "parts": [{"text": PROMPT}]}],
        "generationConfig": {"maxOutputTokens": 1},
    })
}

fn default_base_url(kind: UpstreamKind) -> Option<Url> {
    cc_lb_providers::builtin_provider_registry()
        .auth_kind_for_upstream_kind(kind)
        .and_then(|auth_kind| auth_kind.default_base_url_parsed().ok())
}

/// The model is untrusted text recorded from traffic or listed by the
/// provider. Accept only a plain identifier; path-embedded providers
/// additionally pass [`model_id`].
fn safe_model(kind: UpstreamKind, model: &str) -> bool {
    !model.is_empty()
        && model.len() <= MAX_MODEL_BYTES
        && model
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'/'))
        && !model.contains("..")
        && (!matches!(
            kind,
            UpstreamKind::GeminiApiKey
                | UpstreamKind::VertexApiKey
                | UpstreamKind::VertexCredential
        ) || model_id(model).is_ok())
}

/// Whether Google says that this location does not serve `model`.
fn refuses_vertex_model(body: &[u8], model: &str) -> bool {
    sonic_rs::from_slice::<serde_json::Value>(body).is_ok_and(|error| {
        error
            .pointer("/error/message")
            .and_then(serde_json::Value::as_str)
            .zip(model_id(model).ok())
            .is_some_and(|(message, id)| cc_lb_vertex_rewrite::rejects_publisher_model(message, id))
    })
}

/// True only for the provider's specific "this model does not exist or is
/// not available" rejection. Any other error stays a single probe.
fn model_rejected(kind: UpstreamKind, status: StatusCode, body: &[u8]) -> bool {
    let Ok(error) = sonic_rs::from_slice::<serde_json::Value>(body) else {
        return false;
    };
    fn field<'a>(value: &'a serde_json::Value, pointer: &str) -> &'a str {
        value
            .pointer(pointer)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
    }
    let text = |pointer: &str| field(&error, pointer).to_owned();
    let missing = matches!(status, StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND);
    match kind {
        UpstreamKind::AnthropicApiKey => {
            status == StatusCode::NOT_FOUND
                && text("/error/type") == "not_found_error"
                && text("/error/message").starts_with("model:")
        }
        UpstreamKind::OpenaiApiKey => missing && text("/error/code") == "model_not_found",
        UpstreamKind::XaiApiKey => {
            let message = text("/error").to_ascii_lowercase();
            missing
                && (text("/error/code") == "model_not_found"
                    || (message.contains("model")
                        && (message.contains("does not exist") || message.contains("not found"))))
        }
        UpstreamKind::GeminiApiKey
        | UpstreamKind::VertexApiKey
        | UpstreamKind::VertexCredential => {
            status == StatusCode::NOT_FOUND
                && text("/error/status") == "NOT_FOUND"
                && text("/error/message")
                    .to_ascii_lowercase()
                    .contains("model")
        }
        UpstreamKind::AnthropicOauth
        | UpstreamKind::OpenaiOauth
        | UpstreamKind::GeminiOauth
        | UpstreamKind::XaiOauth
        // The Muse probe names no model.
        | UpstreamKind::MuseApiKey
        | UpstreamKind::MuseOauth => false,
    }
}

/// Model ids that are not plain text generation on the probe endpoint.
const NON_TEXT_MODEL_MARKERS: &[&str] = &[
    "audio",
    "computer-use",
    "deep-research",
    "embedding",
    "image",
    "imagine",
    "instruct",
    "live",
    "moderation",
    "realtime",
    "search",
    "transcribe",
    "tts",
    "vision",
];

/// Anthropic/OpenAI/xAI `data[].id`, Gemini `models[].name`, and Vertex
/// `publisherModels[].name`.
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ModelList {
    data: Vec<ListedId>,
    models: Vec<ListedName>,
    publisher_models: Vec<ListedName>,
}

#[derive(Deserialize)]
struct ListedId {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedName {
    name: String,
    #[serde(default)]
    supported_generation_methods: Option<Vec<String>>,
}

/// One listed text model of the upstream's family, never `rejected`,
/// preferring the provider's low-cost tier, then the lexically newest id.
fn pick_model(kind: UpstreamKind, body: &[u8], rejected: &str) -> Option<String> {
    let (family, prefer): (&str, &[&str]) = match kind {
        UpstreamKind::AnthropicApiKey => ("claude-", &["haiku", "sonnet"]),
        UpstreamKind::OpenaiApiKey => ("gpt-", &["nano", "mini"]),
        UpstreamKind::XaiApiKey => ("grok-", &["mini", "fast"]),
        UpstreamKind::GeminiApiKey
        | UpstreamKind::VertexApiKey
        | UpstreamKind::VertexCredential => ("gemini-", &["flash-lite", "flash"]),
        _ => return None,
    };
    let list: ModelList = serde_json::from_slice(body).ok()?;
    fn last_segment(id: &str) -> String {
        id.rsplit('/').next().unwrap_or_default().to_owned()
    }
    let rejected = last_segment(rejected);
    let named = list
        .models
        .iter()
        .chain(&list.publisher_models)
        .filter(|model| {
            model
                .supported_generation_methods
                .as_ref()
                .is_none_or(|methods| methods.iter().any(|method| method == "generateContent"))
        })
        .map(|model| last_segment(&model.name));
    list.data
        .iter()
        .map(|model| model.id.clone())
        .chain(named)
        .filter(|id| {
            id.starts_with(family)
                && *id != rejected
                && safe_model(kind, id)
                && !NON_TEXT_MODEL_MARKERS
                    .iter()
                    .any(|marker| id.contains(marker))
        })
        .min_by(|a, b| {
            let rank = |id: &str| {
                prefer
                    .iter()
                    .position(|tier| id.contains(tier))
                    .unwrap_or(prefer.len())
            };
            rank(a.as_str())
                .cmp(&rank(b.as_str()))
                .then_with(|| b.cmp(a))
        })
}

/// Sends once and reads the bounded body, all under the per-probe deadline.
async fn send(api: &AnthropicOrgApi, request: Request<Full<Bytes>>) -> Option<(StatusCode, Bytes)> {
    let limits = api.limits();
    let max_body_bytes = limits.max_body_bytes;
    let exchange = async {
        let response = api.http().request(request).await.ok()?;
        let (parts, body) = response.into_parts();
        let body = Limited::new(body, max_body_bytes)
            .collect()
            .await
            .ok()?
            .to_bytes();
        Some((parts.status, body))
    };
    tokio::time::timeout(limits.per_probe, exchange)
        .await
        .ok()
        .flatten()
}

/// `Recovered` means only that the key is valid. A client request that still
/// gets a 402 stops the upstream again.
fn muse_key_verdict(record: &UpstreamRecord, status: StatusCode, body: &[u8]) -> ProbeResult {
    #[derive(Deserialize)]
    struct Listing {
        object: String,
        #[serde(rename = "data")]
        _data: Vec<serde::de::IgnoredAny>,
    }
    if status.is_success() {
        // A captive portal or gateway page proves nothing about the key.
        return if serde_json::from_slice::<Listing>(body)
            .is_ok_and(|listing| listing.object == "list")
        {
            ProbeResult::Recovered
        } else {
            ProbeResult::Inconclusive
        };
    }
    verdict(record, status, body)
}

fn verdict(record: &UpstreamRecord, status: StatusCode, body: &[u8]) -> ProbeResult {
    if status.is_success() {
        return if metered(record.kind, body) {
            ProbeResult::Recovered
        } else {
            ProbeResult::Inconclusive
        };
    }
    if !status.is_client_error() {
        return ProbeResult::Inconclusive;
    }
    let Ok(error) = sonic_rs::from_slice::<serde_json::Value>(body) else {
        return ProbeResult::Inconclusive;
    };
    match classify_value_for_upstream(record, status.as_u16(), &error).map(|stop| stop.reason()) {
        Some(ApiKeyStopReason::Billing) => {
            let reset = if record.kind == UpstreamKind::AnthropicApiKey {
                error
                    .pointer("/error/message")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|message| message.split_once("You will regain access on "))
                    .and_then(|(_, timestamp)| {
                        chrono::NaiveDateTime::parse_from_str(
                            timestamp.trim_end_matches('.'),
                            "%Y-%m-%d at %H:%M UTC",
                        )
                        .ok()
                    })
                    .map(|reset| reset.and_utc())
            } else {
                None
            };
            ProbeResult::Billing { reset }
        }
        Some(ApiKeyStopReason::Invalid) => ProbeResult::Invalid,
        None => ProbeResult::Inconclusive,
    }
}

#[derive(Deserialize)]
struct AnthropicMessage {
    #[serde(rename = "type")]
    kind: String,
    usage: InputOutput,
}

#[derive(Deserialize)]
struct OpenaiResponse {
    object: String,
    status: String,
    usage: InputOutput,
}

#[derive(Deserialize)]
struct InputOutput {
    input_tokens: u64,
    #[serde(rename = "output_tokens")]
    _output_tokens: u64,
}

#[derive(Deserialize)]
struct ChatCompletion {
    object: String,
    usage: ChatUsage,
}

#[derive(Deserialize)]
struct ChatUsage {
    prompt_tokens: u64,
    #[serde(rename = "completion_tokens")]
    _completion_tokens: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenerateContent {
    usage_metadata: GeminiUsage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiUsage {
    prompt_token_count: u64,
}

/// True when `body` is the provider's own inference success with metered
/// input. Output may be zero (for example, a reasoning model spending the
/// whole cap): the provider still billed the call, so credit is back and
/// probing again would only spend more. An HTTP 200 from anything else (a
/// captive portal, a gateway page) proves nothing about credit.
fn metered(kind: UpstreamKind, body: &[u8]) -> bool {
    match kind {
        UpstreamKind::AnthropicApiKey => serde_json::from_slice::<AnthropicMessage>(body)
            .is_ok_and(|message| message.kind == "message" && message.usage.input_tokens > 0),
        UpstreamKind::OpenaiApiKey => {
            serde_json::from_slice::<OpenaiResponse>(body).is_ok_and(|response| {
                response.object == "response"
                    && matches!(response.status.as_str(), "completed" | "incomplete")
                    && response.usage.input_tokens > 0
            })
        }
        UpstreamKind::XaiApiKey => {
            serde_json::from_slice::<ChatCompletion>(body).is_ok_and(|completion| {
                completion.object == "chat.completion" && completion.usage.prompt_tokens > 0
            })
        }
        UpstreamKind::GeminiApiKey
        | UpstreamKind::VertexApiKey
        | UpstreamKind::VertexCredential => serde_json::from_slice::<GenerateContent>(body)
            .is_ok_and(|response| response.usage_metadata.prompt_token_count > 0),
        UpstreamKind::AnthropicOauth
        | UpstreamKind::OpenaiOauth
        | UpstreamKind::GeminiOauth
        | UpstreamKind::XaiOauth
        // The Muse probe never sends inference.
        | UpstreamKind::MuseApiKey
        | UpstreamKind::MuseOauth => false,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::extract::Request as AxumRequest;
    use cc_lb_credential_runtime::{MintError, MintedCredential};
    use cc_lb_domain::{VertexApiVersion, VertexTarget, VertexUpstreamConfig};
    use http::HeaderMap;
    use serde_json::Value;
    use uuid::Uuid;

    use super::*;

    const KEY: &str = "sk-probe-test-key-0001";
    const WIF_TOKEN: &str = "wif-probe-test-token";

    #[derive(Debug)]
    struct ProbeMinter {
        error: Option<MintError>,
        quota_project: Option<&'static str>,
        calls: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl CredentialMinter for ProbeMinter {
        async fn mint(&self) -> Result<MintedCredential, MintError> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if let Some(error) = self.error {
                return Err(error);
            }
            Ok(MintedCredential {
                secret: zeroize::Zeroizing::new(WIF_TOKEN.to_owned()),
                expires_at_unix: u64::MAX,
                quota_project: self.quota_project.map(str::to_owned),
                anthropic_grant: None,
                openai_grant: None,
            })
        }

        fn metric_provider(&self) -> &'static str {
            "test"
        }

        fn metric_auth_kind(&self) -> &'static str {
            "test"
        }

        fn failure_policy(&self) -> FailurePolicy {
            FailurePolicy::Wif
        }

        fn quota_project(&self) -> Option<&str> {
            self.quota_project
        }
    }

    #[derive(Debug)]
    struct Seen {
        method: Method,
        path_and_query: String,
        headers: HeaderMap,
        body: Bytes,
    }

    type Log = Arc<Mutex<Vec<Seen>>>;

    /// Serves `status` and `body` for every request and records each one.
    async fn fake(status: StatusCode, body: Bytes, location: Option<&'static str>) -> (Url, Log) {
        serve(vec![(status, body)], location).await
    }

    /// Serves the `script` responses in order (the last one repeats) and
    /// records each request.
    async fn serve(script: Vec<(StatusCode, Bytes)>, location: Option<&'static str>) -> (Url, Log) {
        let seen: Log = Arc::default();
        let log = Arc::clone(&seen);
        let script = Arc::new(script);
        let router = Router::new().fallback(move |request: AxumRequest| {
            let log = Arc::clone(&log);
            let script = Arc::clone(&script);
            async move {
                let (parts, request_body) = request.into_parts();
                let request_body = axum::body::to_bytes(request_body, 1 << 20)
                    .await
                    .unwrap_or_default();
                let mut seen = log.lock().expect("log lock");
                let (status, body) = script[seen.len().min(script.len() - 1)].clone();
                seen.push(Seen {
                    method: parts.method,
                    path_and_query: parts
                        .uri
                        .path_and_query()
                        .map(|pq| pq.as_str().to_owned())
                        .unwrap_or_default(),
                    headers: parts.headers,
                    body: request_body,
                });
                drop(seen);
                let mut response = http::Response::builder().status(status);
                if let Some(location) = location {
                    response = response.header(http::header::LOCATION, location);
                }
                response
                    .body(axum::body::Body::from(body))
                    .expect("fake response")
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind fake upstream");
        let addr = listener.local_addr().expect("fake upstream addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        let url = Url::parse(&format!("http://{addr}/")).expect("fake upstream url");
        (url, seen)
    }

    fn api() -> AnthropicOrgApi {
        AnthropicOrgApi::with_origin(Url::parse("https://api.anthropic.com/").expect("origin"))
    }

    fn aead() -> AeadService {
        AeadService::from_master_key([19; 32])
    }

    fn record(aead: &AeadService, kind: UpstreamKind, base_url: Option<Url>) -> UpstreamRecord {
        let id = Uuid::new_v4();
        UpstreamRecord {
            id,
            name: "probe".to_owned(),
            kind,
            base_url,
            enabled: true,
            api_key_ciphertext: Some(
                aead.encrypt(KEY.as_bytes(), id.as_bytes())
                    .expect("encrypt key"),
            ),
            ..UpstreamRecord::default()
        }
    }

    fn wif_record(kind: UpstreamKind, base: Url) -> UpstreamRecord {
        UpstreamRecord {
            kind,
            enabled: true,
            credential_mode: CredentialMode::Wif,
            base_url: Some(base),
            ..UpstreamRecord::default()
        }
    }

    fn header<'a>(seen: &'a Seen, name: &str) -> Option<&'a str> {
        seen.headers.get(name).and_then(|value| value.to_str().ok())
    }

    fn json_body(seen: &Seen) -> Value {
        serde_json::from_slice(&seen.body).expect("probe body is JSON")
    }

    fn only(log: &Log) -> Seen {
        let mut seen = log.lock().expect("log lock");
        assert_eq!(seen.len(), 1, "exactly one probe request");
        seen.remove(0)
    }

    const ANTHROPIC_OK: &str = r#"{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"text","text":"p"}],"model":"claude-haiku-4-5","stop_reason":"max_tokens","usage":{"input_tokens":8,"output_tokens":1}}"#;

    #[tokio::test]
    async fn anthropic_probe_is_minimal_and_signed_like_the_upstream() {
        let (base, log) = fake(
            StatusCode::OK,
            Bytes::from_static(ANTHROPIC_OK.as_bytes()),
            None,
        )
        .await;
        let aead = aead();
        let mut record = record(&aead, UpstreamKind::AnthropicApiKey, Some(base));
        record.workspace_id = Some("wrkspc_01probe".to_owned());

        let result = check(&api(), &aead, &record, "claude-haiku-4-5").await;

        assert_eq!(result, ProbeResult::Recovered);
        let seen = only(&log);
        assert_eq!(seen.method, Method::POST);
        assert_eq!(seen.path_and_query, "/v1/messages");
        assert_eq!(header(&seen, "x-api-key"), Some(KEY));
        assert_eq!(header(&seen, "anthropic-version"), Some(ANTHROPIC_VERSION));
        assert_eq!(
            header(&seen, ANTHROPIC_WORKSPACE_ID_HEADER),
            Some("wrkspc_01probe")
        );
        assert_eq!(header(&seen, "authorization"), None);
        assert_eq!(
            json_body(&seen),
            json!({
                "model": "claude-haiku-4-5",
                "max_tokens": 1,
                "messages": [{"role": "user", "content": "ping"}],
            })
        );
    }

    #[tokio::test]
    async fn openai_probe_uses_responses_with_store_false_and_minimum_cap() {
        let ok = r#"{"id":"resp_1","object":"response","status":"incomplete","usage":{"input_tokens":7,"output_tokens":16,"total_tokens":23}}"#;
        let (base, log) = fake(StatusCode::OK, Bytes::from_static(ok.as_bytes()), None).await;
        let aead = aead();
        let record = record(&aead, UpstreamKind::OpenaiApiKey, Some(base));

        let result = check(&api(), &aead, &record, "gpt-5-mini").await;

        assert_eq!(result, ProbeResult::Recovered);
        let seen = only(&log);
        assert_eq!(seen.path_and_query, "/v1/responses");
        assert_eq!(
            header(&seen, "authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        assert_eq!(
            json_body(&seen),
            json!({"model": "gpt-5-mini", "input": "ping", "max_output_tokens": 16, "store": false})
        );
    }

    #[tokio::test]
    async fn muse_probe_only_lists_models_and_never_generates() {
        for (status, body, expected) in [
            (
                StatusCode::OK,
                r#"{"object":"list","data":[{"id":"muse-spark-1.3"}]}"#,
                ProbeResult::Recovered,
            ),
            (
                StatusCode::OK,
                r#"{"object":"list","data":[]}"#,
                ProbeResult::Recovered,
            ),
            (
                StatusCode::OK,
                "<html>sign in</html>",
                ProbeResult::Inconclusive,
            ),
            (
                StatusCode::UNAUTHORIZED,
                r#"{"error":{"message":"Unauthorized","type":"authentication_error","code":"invalid_api_key"}}"#,
                ProbeResult::Invalid,
            ),
            (
                StatusCode::PAYMENT_REQUIRED,
                r#"{"error":{"message":"Billing","type":"billing_error","code":"billing_not_configured"}}"#,
                ProbeResult::Billing { reset: None },
            ),
            (
                StatusCode::FORBIDDEN,
                r#"{"error":{"message":"Denied","type":"permission_error","code":"client_attestation_denied"}}"#,
                ProbeResult::Inconclusive,
            ),
            (StatusCode::BAD_GATEWAY, "", ProbeResult::Inconclusive),
        ] {
            for model in ["muse-spark-1.3", "", "../unsafe"] {
                let (base, log) = fake(status, Bytes::from_static(body.as_bytes()), None).await;
                let aead = aead();
                let record = record(&aead, UpstreamKind::MuseApiKey, Some(base));

                assert_eq!(
                    check(&api(), &aead, &record, model).await,
                    expected,
                    "{status} {body}"
                );
                let seen = only(&log);
                assert_eq!(seen.method, Method::GET);
                assert_eq!(seen.path_and_query, "/v1/models");
                assert!(seen.body.is_empty());
                assert_eq!(
                    header(&seen, "authorization"),
                    Some(format!("Bearer {KEY}").as_str())
                );
                assert_eq!(header(&seen, "x-client-id"), None);
                assert_eq!(header(&seen, "user-agent"), None);
            }
        }
    }

    #[tokio::test]
    async fn xai_probe_uses_chat_completions_with_one_token() {
        let ok = r#"{"id":"c1","object":"chat.completion","choices":[],"usage":{"prompt_tokens":9,"completion_tokens":1,"total_tokens":10}}"#;
        let (base, log) = fake(StatusCode::OK, Bytes::from_static(ok.as_bytes()), None).await;
        let aead = aead();
        let record = record(&aead, UpstreamKind::XaiApiKey, Some(base));

        let result = check(&api(), &aead, &record, "grok-4").await;

        assert_eq!(result, ProbeResult::Recovered);
        let seen = only(&log);
        assert_eq!(seen.path_and_query, "/v1/chat/completions");
        assert_eq!(
            header(&seen, "authorization"),
            Some(format!("Bearer {KEY}").as_str())
        );
        assert_eq!(
            json_body(&seen),
            json!({
                "model": "grok-4",
                "max_completion_tokens": 1,
                "messages": [{"role": "user", "content": "ping"}],
            })
        );
    }

    const GEMINI_OK: &str = r#"{"candidates":[{"finishReason":"MAX_TOKENS"}],"usageMetadata":{"promptTokenCount":2,"totalTokenCount":3}}"#;

    #[tokio::test]
    async fn gemini_probe_targets_generate_content_with_key_header() {
        let (base, log) = fake(
            StatusCode::OK,
            Bytes::from_static(GEMINI_OK.as_bytes()),
            None,
        )
        .await;
        let aead = aead();
        let record = record(&aead, UpstreamKind::GeminiApiKey, Some(base));

        let result = check(&api(), &aead, &record, "models/gemini-2.5-flash").await;

        assert_eq!(result, ProbeResult::Recovered);
        let seen = only(&log);
        assert_eq!(
            seen.path_and_query,
            "/v1beta/models/gemini-2.5-flash:generateContent"
        );
        assert_eq!(header(&seen, "x-goog-api-key"), Some(KEY));
        assert_eq!(header(&seen, "authorization"), None);
        assert_eq!(json_body(&seen), gemini_body());
    }

    #[tokio::test]
    async fn vertex_api_key_probe_uses_the_configured_target() {
        let (base, log) = fake(
            StatusCode::OK,
            Bytes::from_static(GEMINI_OK.as_bytes()),
            None,
        )
        .await;
        let aead = aead();
        let mut record = record(&aead, UpstreamKind::VertexApiKey, Some(base));
        record.vertex = Some(VertexUpstreamConfig {
            target: VertexTarget::Regional {
                project_id: "probe-project".into(),
                location: "us-central1".into(),
            },
            api_version: VertexApiVersion::V1,
            fallback_locations: Vec::new(),
        });

        let result = check(&api(), &aead, &record, "gemini-2.5-flash").await;

        assert_eq!(result, ProbeResult::Recovered);
        let seen = only(&log);
        assert_eq!(
            seen.path_and_query,
            "/v1/projects/probe-project/locations/us-central1/publishers/google/models/gemini-2.5-flash:generateContent"
        );
        assert_eq!(header(&seen, "x-goog-api-key"), Some(KEY));
        assert_eq!(json_body(&seen), gemini_body());
    }

    #[tokio::test]
    async fn vertex_probe_follows_the_model_to_another_allowed_location() {
        let missing = |location: &str| {
            Bytes::from(format!(
                r#"{{"error":{{"code":404,"message":"Publisher model `projects/probe-project/locations/{location}/publishers/google/models/gemini-2.5-flash` was not found or your project does not have access to it.","status":"NOT_FOUND"}}}}"#
            ))
        };
        let (base, log) = serve(
            vec![
                (StatusCode::NOT_FOUND, missing("global")),
                (StatusCode::OK, Bytes::from_static(GEMINI_OK.as_bytes())),
            ],
            None,
        )
        .await;
        let aead = aead();
        let mut record = record(&aead, UpstreamKind::VertexApiKey, Some(base));
        record.vertex = Some(VertexUpstreamConfig {
            target: VertexTarget::Regional {
                project_id: "probe-project".into(),
                location: "global".into(),
            },
            api_version: VertexApiVersion::V1,
            fallback_locations: vec!["us".into(), "eu".into()],
        });

        assert_eq!(
            check(&api(), &aead, &record, "gemini-2.5-flash").await,
            ProbeResult::Recovered
        );
        let seen = log.lock().expect("log lock");
        let paths: Vec<_> = seen
            .iter()
            .map(|seen| seen.path_and_query.as_str())
            .collect();
        assert_eq!(
            paths,
            ["global", "us"].map(|location| format!(
                "/v1/projects/probe-project/locations/{location}/publishers/google/models/gemini-2.5-flash:generateContent"
            ))
        );
    }

    #[tokio::test]
    async fn vertex_probe_stays_put_when_another_resource_is_missing() {
        let other = r#"{"error":{"code":404,"message":"Tuned model resource was not found.","status":"NOT_FOUND"}}"#;
        let (base, log) = serve(
            script(&[
                (StatusCode::NOT_FOUND, other),
                (StatusCode::FORBIDDEN, "{}"),
            ]),
            None,
        )
        .await;
        let aead = aead();
        let mut record = record(&aead, UpstreamKind::VertexApiKey, Some(base));
        record.vertex = Some(VertexUpstreamConfig {
            target: VertexTarget::Regional {
                project_id: "probe-project".into(),
                location: "global".into(),
            },
            api_version: VertexApiVersion::V1,
            fallback_locations: vec!["us".into(), "eu".into()],
        });

        check(&api(), &aead, &record, "gemini-2.5-flash").await;
        let seen = log.lock().expect("log lock");
        assert!(!seen.is_empty());
        assert!(
            seen.iter()
                .all(|seen| !seen.path_and_query.contains("/locations/us/")),
            "only a refusal of the model moves the probe"
        );
    }

    #[tokio::test]
    async fn wif_recovery_sends_native_metered_inference_with_effective_bearer_headers() {
        for (kind, model, path, response) in [
            (
                UpstreamKind::AnthropicApiKey,
                "claude-haiku-4-5",
                "/v1/messages",
                ANTHROPIC_OK,
            ),
            (
                UpstreamKind::OpenaiApiKey,
                "gpt-5-mini",
                "/v1/responses",
                r#"{"object":"response","status":"completed","usage":{"input_tokens":7,"output_tokens":1}}"#,
            ),
            (
                UpstreamKind::GeminiApiKey,
                "gemini-2.5-flash",
                "/v1beta/models/gemini-2.5-flash:generateContent",
                GEMINI_OK,
            ),
            (
                UpstreamKind::VertexCredential,
                "gemini-2.5-flash",
                "/v1/projects/probe-project/locations/us-central1/publishers/google/models/gemini-2.5-flash:generateContent",
                GEMINI_OK,
            ),
        ] {
            let (base, log) = fake(
                StatusCode::OK,
                Bytes::from_static(response.as_bytes()),
                None,
            )
            .await;
            let mut record = wif_record(kind, base);
            let minter = ProbeMinter {
                error: None,
                quota_project: (kind == UpstreamKind::GeminiApiKey).then_some("gemini-quota"),
                calls: AtomicUsize::new(0),
            };
            if kind == UpstreamKind::AnthropicApiKey {
                record.workspace_id = Some("workspace-probe".to_owned());
            }
            if kind == UpstreamKind::VertexCredential {
                record.vertex = Some(VertexUpstreamConfig {
                    target: VertexTarget::Regional {
                        project_id: "probe-project".into(),
                        location: "us-central1".into(),
                    },
                    api_version: VertexApiVersion::V1,
                    fallback_locations: Vec::new(),
                });
                record.vertex_quota_project_id = Some("vertex-quota".to_owned());
            }

            assert_eq!(
                check_wif_with_minter(&api(), &minter, &record, model).await,
                ProbeResult::Recovered,
                "{kind:?}"
            );
            assert_eq!(minter.calls.load(Ordering::Relaxed), 1);
            let seen = only(&log);
            assert_eq!(seen.method, Method::POST);
            assert_eq!(seen.path_and_query, path);
            assert_eq!(
                header(&seen, "authorization"),
                Some("Bearer wif-probe-test-token")
            );
            assert_eq!(header(&seen, "x-api-key"), None);
            assert_eq!(header(&seen, "x-goog-api-key"), None);
            match kind {
                UpstreamKind::AnthropicApiKey => {
                    assert_eq!(header(&seen, "anthropic-version"), Some(ANTHROPIC_VERSION));
                    assert_eq!(
                        header(&seen, ANTHROPIC_WORKSPACE_ID_HEADER),
                        Some("workspace-probe")
                    );
                    assert_eq!(json_body(&seen)["max_tokens"], 1);
                }
                UpstreamKind::OpenaiApiKey => {
                    assert_eq!(json_body(&seen)["store"], false);
                }
                UpstreamKind::GeminiApiKey => {
                    assert_eq!(header(&seen, "x-goog-user-project"), Some("gemini-quota"));
                    assert_eq!(json_body(&seen), gemini_body());
                }
                UpstreamKind::VertexCredential => {
                    assert_eq!(header(&seen, "x-goog-user-project"), Some("vertex-quota"));
                    assert_eq!(json_body(&seen), gemini_body());
                }
                _ => unreachable!(),
            }
        }
    }

    #[tokio::test]
    async fn wif_inference_requires_metering_and_does_not_latch_bearer_rejections() {
        for (status, body, expected) in [
            (StatusCode::OK, r#"{"ok":true}"#, ProbeResult::Inconclusive),
            (
                StatusCode::UNAUTHORIZED,
                r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
                ProbeResult::Inconclusive,
            ),
            (
                StatusCode::BAD_REQUEST,
                r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API."}}"#,
                ProbeResult::Billing { reset: None },
            ),
        ] {
            let (base, log) = fake(status, Bytes::from_static(body.as_bytes()), None).await;
            let record = wif_record(UpstreamKind::AnthropicApiKey, base);
            let minter = ProbeMinter {
                error: None,
                quota_project: None,
                calls: AtomicUsize::new(0),
            };
            assert_eq!(
                check_wif_with_minter(&api(), &minter, &record, "claude-haiku-4-5").await,
                expected
            );
            only(&log);
        }
    }

    #[tokio::test]
    async fn wif_mint_latches_only_definitive_exchange_errors_and_never_sends_inference() {
        let (base, log) = fake(
            StatusCode::OK,
            Bytes::from_static(ANTHROPIC_OK.as_bytes()),
            None,
        )
        .await;
        let mut record = wif_record(UpstreamKind::AnthropicApiKey, base);
        let terminal = "wif_reconfiguration_required";
        for (error, expected) in [
            (
                MintError::UnauthorizedClient,
                ProbeResult::WifTerminal(terminal),
            ),
            (MintError::Unauthorized, ProbeResult::Inconclusive),
            (MintError::InvalidGrant, ProbeResult::Inconclusive),
        ] {
            let minter = ProbeMinter {
                error: Some(error),
                quota_project: None,
                calls: AtomicUsize::new(0),
            };
            assert_eq!(
                check_wif_with_minter(&api(), &minter, &record, "claude-haiku-4-5").await,
                expected
            );
            record.last_apply_error = Some(terminal.to_owned());
            assert_eq!(
                check_wif_with_minter(&api(), &minter, &record, "claude-haiku-4-5").await,
                ProbeResult::Inconclusive
            );
            assert_eq!(minter.calls.load(Ordering::Relaxed), 1);
            record.last_apply_error = None;
        }
        assert!(log.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn success_without_provider_usage_is_inconclusive() {
        for body in [
            r#"{"type":"message","usage":{"input_tokens":0,"output_tokens":0}}"#,
            r#"{"ok":true}"#,
            "<html>portal</html>",
        ] {
            let (base, _log) =
                fake(StatusCode::OK, Bytes::from_static(body.as_bytes()), None).await;
            let aead = aead();
            let record = record(&aead, UpstreamKind::AnthropicApiKey, Some(base));
            assert_eq!(
                check(&api(), &aead, &record, "claude-haiku-4-5").await,
                ProbeResult::Inconclusive,
                "{body}"
            );
        }
    }

    #[test]
    fn billed_success_requires_native_shape_and_positive_input() {
        use UpstreamKind::{AnthropicApiKey, GeminiApiKey, OpenaiApiKey, VertexApiKey, XaiApiKey};
        let recovered = [
            (
                AnthropicApiKey,
                r#"{"type":"message","usage":{"input_tokens":8,"output_tokens":0}}"#,
            ),
            (
                OpenaiApiKey,
                r#"{"object":"response","status":"incomplete","usage":{"input_tokens":7,"output_tokens":0}}"#,
            ),
            (
                OpenaiApiKey,
                r#"{"object":"response","status":"completed","usage":{"input_tokens":7,"output_tokens":3}}"#,
            ),
            (
                XaiApiKey,
                r#"{"object":"chat.completion","usage":{"prompt_tokens":9,"completion_tokens":0}}"#,
            ),
            (GeminiApiKey, r#"{"usageMetadata":{"promptTokenCount":2}}"#),
            (VertexApiKey, r#"{"usageMetadata":{"promptTokenCount":2}}"#),
        ];
        for (kind, body) in recovered {
            let record = UpstreamRecord {
                kind,
                ..Default::default()
            };
            assert_eq!(
                verdict(&record, StatusCode::OK, body.as_bytes()),
                ProbeResult::Recovered,
                "{kind:?} {body}"
            );
        }
        let inconclusive = [
            // Zero input: nothing was metered.
            (
                AnthropicApiKey,
                r#"{"type":"message","usage":{"input_tokens":0,"output_tokens":1}}"#,
            ),
            (
                OpenaiApiKey,
                r#"{"object":"response","status":"completed","usage":{"input_tokens":0,"output_tokens":1}}"#,
            ),
            (
                XaiApiKey,
                r#"{"object":"chat.completion","usage":{"prompt_tokens":0,"completion_tokens":1}}"#,
            ),
            (GeminiApiKey, r#"{"usageMetadata":{"promptTokenCount":0}}"#),
            // Wrong native type or status.
            (
                AnthropicApiKey,
                r#"{"type":"error","usage":{"input_tokens":8,"output_tokens":1}}"#,
            ),
            (
                OpenaiApiKey,
                r#"{"object":"response","status":"failed","usage":{"input_tokens":7,"output_tokens":0}}"#,
            ),
            (
                OpenaiApiKey,
                r#"{"object":"chat.completion","status":"completed","usage":{"input_tokens":7,"output_tokens":1}}"#,
            ),
            (
                XaiApiKey,
                r#"{"object":"response","usage":{"prompt_tokens":9,"completion_tokens":1}}"#,
            ),
            // Malformed or missing usage fields.
            (
                AnthropicApiKey,
                r#"{"type":"message","usage":{"input_tokens":8,"output_tokens":"1"}}"#,
            ),
            (
                AnthropicApiKey,
                r#"{"type":"message","usage":{"input_tokens":8}}"#,
            ),
            (
                XaiApiKey,
                r#"{"object":"chat.completion","usage":{"prompt_tokens":9,"completion_tokens":-1}}"#,
            ),
            (
                VertexApiKey,
                r#"{"usageMetadata":{"promptTokenCount":"2"}}"#,
            ),
        ];
        for (kind, body) in inconclusive {
            let record = UpstreamRecord {
                kind,
                ..Default::default()
            };
            assert_eq!(
                verdict(&record, StatusCode::OK, body.as_bytes()),
                ProbeResult::Inconclusive,
                "{kind:?} {body}"
            );
        }
    }

    #[tokio::test]
    async fn zero_output_billed_success_recovers_over_http() {
        let body = r#"{"id":"resp_1","object":"response","status":"incomplete","usage":{"input_tokens":7,"output_tokens":0}}"#;
        let (base, log) = fake(StatusCode::OK, Bytes::from_static(body.as_bytes()), None).await;
        let aead = aead();
        let record = record(&aead, UpstreamKind::OpenaiApiKey, Some(base));

        let result = check(&api(), &aead, &record, "gpt-5-mini").await;

        assert_eq!(result, ProbeResult::Recovered);
        only(&log);
    }

    #[tokio::test]
    async fn rejections_map_through_the_shared_classifier() {
        let credit = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits."}}"#;
        let invalid = r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#;
        let ordinary = r#"{"type":"error","error":{"type":"invalid_request_error","message":"max_tokens: Field required"}}"#;
        for (status, body, expected) in [
            (
                StatusCode::BAD_REQUEST,
                credit,
                ProbeResult::Billing { reset: None },
            ),
            (
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"type":"error","error":{"type":"rate_limit_error","message":"You have reached your API usage limits. You will regain access on 2027-01-01 at 00:00 UTC."}}"#,
                ProbeResult::Billing {
                    reset: Some("2027-01-01T00:00:00Z".parse().unwrap()),
                },
            ),
            (StatusCode::UNAUTHORIZED, invalid, ProbeResult::Invalid),
            (StatusCode::BAD_REQUEST, ordinary, ProbeResult::Inconclusive),
            (
                StatusCode::TOO_MANY_REQUESTS,
                ordinary,
                ProbeResult::Inconclusive,
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                ordinary,
                ProbeResult::Inconclusive,
            ),
            (
                StatusCode::NOT_FOUND,
                r#"{"type":"error","error":{"type":"not_found_error","message":"Not found"}}"#,
                ProbeResult::Inconclusive,
            ),
        ] {
            let (base, log) = fake(status, Bytes::from_static(body.as_bytes()), None).await;
            let aead = aead();
            let record = record(&aead, UpstreamKind::AnthropicApiKey, Some(base));
            assert_eq!(
                check(&api(), &aead, &record, "claude-haiku-4-5").await,
                expected,
                "{status}"
            );
            assert_eq!(only(&log).path_and_query, "/v1/messages", "{status}");
        }
    }

    const ANTHROPIC_RETIRED: &str = r#"{"type":"error","error":{"type":"not_found_error","message":"model: claude-3-opus-20240229"}}"#;
    const ANTHROPIC_MODELS: &str = r#"{"data":[{"id":"claude-3-opus-20240229"},{"id":"claude-sonnet-4-5"},{"id":"claude-3-haiku-20240307"},{"id":"claude-haiku-4-5-20251001"}],"has_more":false}"#;

    fn script(steps: &[(StatusCode, &'static str)]) -> Vec<(StatusCode, Bytes)> {
        steps
            .iter()
            .map(|(status, body)| (*status, Bytes::from_static(body.as_bytes())))
            .collect()
    }

    #[tokio::test]
    async fn retired_model_falls_back_once_to_a_listed_low_cost_model() {
        let (base, log) = serve(
            script(&[
                (StatusCode::NOT_FOUND, ANTHROPIC_RETIRED),
                (StatusCode::OK, ANTHROPIC_MODELS),
                (StatusCode::OK, ANTHROPIC_OK),
            ]),
            None,
        )
        .await;
        let aead = aead();
        let mut record = record(&aead, UpstreamKind::AnthropicApiKey, Some(base));
        record.workspace_id = Some("wrkspc_01probe".to_owned());

        let result = check(&api(), &aead, &record, "claude-3-opus-20240229").await;

        assert_eq!(result, ProbeResult::Recovered);
        let seen = std::mem::take(&mut *log.lock().expect("log lock"));
        let paths: Vec<_> = seen.iter().map(|s| s.path_and_query.as_str()).collect();
        assert_eq!(
            paths,
            ["/v1/messages", "/v1/models?limit=1000", "/v1/messages"]
        );
        assert_eq!(seen[1].method, Method::GET);
        assert_eq!(header(&seen[1], "x-api-key"), Some(KEY));
        assert_eq!(
            header(&seen[1], ANTHROPIC_WORKSPACE_ID_HEADER),
            Some("wrkspc_01probe")
        );
        assert_eq!(json_body(&seen[2])["model"], "claude-haiku-4-5-20251001");
        assert_eq!(json_body(&seen[2])["max_tokens"], 1);
    }

    #[tokio::test]
    async fn fallback_is_bounded_to_one_retry() {
        let still_billing = r#"{"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits."}}"#;
        let only_original = r#"{"data":[{"id":"claude-3-opus-20240229"},{"id":"gpt-5"}]}"#;
        for (steps, expected, requests) in [
            // The replacement is also retired: no third inference.
            (
                vec![
                    (StatusCode::NOT_FOUND, ANTHROPIC_RETIRED),
                    (StatusCode::OK, ANTHROPIC_MODELS),
                    (StatusCode::NOT_FOUND, ANTHROPIC_RETIRED),
                ],
                ProbeResult::Inconclusive,
                3,
            ),
            // The replacement still hits billing.
            (
                vec![
                    (StatusCode::NOT_FOUND, ANTHROPIC_RETIRED),
                    (StatusCode::OK, ANTHROPIC_MODELS),
                    (StatusCode::BAD_REQUEST, still_billing),
                ],
                ProbeResult::Billing { reset: None },
                3,
            ),
            // No usable model besides the rejected one.
            (
                vec![
                    (StatusCode::NOT_FOUND, ANTHROPIC_RETIRED),
                    (StatusCode::OK, only_original),
                ],
                ProbeResult::Inconclusive,
                2,
            ),
            // Discovery itself fails transiently.
            (
                vec![
                    (StatusCode::NOT_FOUND, ANTHROPIC_RETIRED),
                    (StatusCode::SERVICE_UNAVAILABLE, "{}"),
                ],
                ProbeResult::Inconclusive,
                2,
            ),
        ] {
            let (base, log) = serve(script(&steps), None).await;
            let aead = aead();
            let record = record(&aead, UpstreamKind::AnthropicApiKey, Some(base));
            assert_eq!(
                check(&api(), &aead, &record, "claude-3-opus-20240229").await,
                expected
            );
            assert_eq!(log.lock().expect("log lock").len(), requests, "{steps:?}");
        }
    }

    #[tokio::test]
    async fn stale_key_rejected_at_discovery_is_invalid_without_retry() {
        let (base, log) = serve(
            script(&[
                (StatusCode::NOT_FOUND, ANTHROPIC_RETIRED),
                (
                    StatusCode::UNAUTHORIZED,
                    r#"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"#,
                ),
            ]),
            None,
        )
        .await;
        let aead = aead();
        let record = record(&aead, UpstreamKind::AnthropicApiKey, Some(base));

        let result = check(&api(), &aead, &record, "claude-3-opus-20240229").await;

        assert_eq!(result, ProbeResult::Invalid);
        assert_eq!(log.lock().expect("log lock").len(), 2);
    }

    #[test]
    fn model_rejection_is_specific_per_provider() {
        use UpstreamKind::{AnthropicApiKey, GeminiApiKey, OpenaiApiKey, VertexApiKey, XaiApiKey};
        let rejected = [
            (AnthropicApiKey, StatusCode::NOT_FOUND, ANTHROPIC_RETIRED),
            (
                OpenaiApiKey,
                StatusCode::NOT_FOUND,
                r#"{"error":{"message":"The model `gpt-4-32k` does not exist or you do not have access to it.","type":"invalid_request_error","code":"model_not_found"}}"#,
            ),
            (
                XaiApiKey,
                StatusCode::NOT_FOUND,
                r#"{"code":"Some requested entity was not found","error":"The model grok-beta does not exist or your team does not have access to it."}"#,
            ),
            (
                GeminiApiKey,
                StatusCode::NOT_FOUND,
                r#"{"error":{"code":404,"message":"models/gemini-1.0-pro is not found for API version v1beta, or is not supported for generateContent.","status":"NOT_FOUND"}}"#,
            ),
            (
                VertexApiKey,
                StatusCode::NOT_FOUND,
                r#"{"error":{"code":404,"message":"Publisher Model `projects/p/locations/us-central1/publishers/google/models/gemini-1.0-pro` was not found or your project does not have access to it.","status":"NOT_FOUND"}}"#,
            ),
        ];
        for (kind, status, body) in rejected {
            assert!(model_rejected(kind, status, body.as_bytes()), "{kind:?}");
            assert!(
                !model_rejected(kind, StatusCode::TOO_MANY_REQUESTS, body.as_bytes()),
                "{kind:?}"
            );
        }
        for (kind, status, body) in [
            (
                AnthropicApiKey,
                StatusCode::NOT_FOUND,
                r#"{"type":"error","error":{"type":"not_found_error","message":"Not found"}}"#,
            ),
            (
                OpenaiApiKey,
                StatusCode::BAD_REQUEST,
                r#"{"error":{"message":"Unsupported parameter","code":"unsupported_parameter"}}"#,
            ),
            (
                GeminiApiKey,
                StatusCode::NOT_FOUND,
                r#"{"error":{"code":404,"message":"Requested entity was not found.","status":"NOT_FOUND"}}"#,
            ),
            (XaiApiKey, StatusCode::NOT_FOUND, "<html>not found</html>"),
        ] {
            assert!(
                !model_rejected(kind, status, body.as_bytes()),
                "{kind:?} {body}"
            );
        }
    }

    #[test]
    fn picks_one_low_cost_text_model_of_the_family() {
        use UpstreamKind::{GeminiApiKey, OpenaiApiKey, VertexApiKey, XaiApiKey};
        for (kind, body, rejected, expected) in [
            (
                OpenaiApiKey,
                r#"{"object":"list","data":[{"id":"gpt-4o-realtime-preview"},{"id":"gpt-5"},{"id":"gpt-4.1-nano"},{"id":"gpt-5-nano"},{"id":"text-embedding-3-small"},{"id":"gpt-image-1-mini"}]}"#,
                "gpt-4-32k",
                Some("gpt-5-nano"),
            ),
            (
                XaiApiKey,
                r#"{"data":[{"id":"grok-4"},{"id":"grok-3-mini"},{"id":"grok-2-image"}]}"#,
                "grok-beta",
                Some("grok-3-mini"),
            ),
            (
                GeminiApiKey,
                r#"{"models":[{"name":"models/gemini-2.5-flash-lite","supportedGenerationMethods":["countTokens"]},{"name":"models/gemini-2.5-flash","supportedGenerationMethods":["generateContent"]},{"name":"models/gemini-2.5-flash-preview-tts","supportedGenerationMethods":["generateContent"]}]}"#,
                "models/gemini-1.0-pro",
                Some("gemini-2.5-flash"),
            ),
            (
                VertexApiKey,
                r#"{"publisherModels":[{"name":"publishers/google/models/gemini-2.5-pro"},{"name":"publishers/google/models/gemini-2.0-flash-lite"}]}"#,
                "gemini-1.0-pro",
                Some("gemini-2.0-flash-lite"),
            ),
            (
                GeminiApiKey,
                r#"{"models":[{"name":"models/gemini-1.0-pro"},{"name":"models/gemini:../x"}]}"#,
                "models/gemini-1.0-pro",
                None,
            ),
            (OpenaiApiKey, "<html></html>", "", None),
        ] {
            assert_eq!(
                pick_model(kind, body.as_bytes(), rejected).as_deref(),
                expected,
                "{kind:?}"
            );
        }
    }

    #[tokio::test]
    async fn redirect_is_not_followed() {
        let (base, log) = fake(
            StatusCode::TEMPORARY_REDIRECT,
            Bytes::from_static(ANTHROPIC_OK.as_bytes()),
            Some("/elsewhere"),
        )
        .await;
        let aead = aead();
        let record = record(&aead, UpstreamKind::AnthropicApiKey, Some(base));

        let result = check(&api(), &aead, &record, "claude-haiku-4-5").await;

        assert_eq!(result, ProbeResult::Inconclusive);
        assert_eq!(only(&log).path_and_query, "/v1/messages");
    }

    #[tokio::test]
    async fn oversized_body_is_inconclusive() {
        let limit = api().limits().max_body_bytes;
        let mut body = ANTHROPIC_OK.as_bytes().to_vec();
        body.resize(limit + 1, b' ');
        let (base, _log) = fake(StatusCode::OK, Bytes::from(body), None).await;
        let aead = aead();
        let record = record(&aead, UpstreamKind::AnthropicApiKey, Some(base));

        let result = check(&api(), &aead, &record, "claude-haiku-4-5").await;

        assert_eq!(result, ProbeResult::Inconclusive);
    }

    #[tokio::test(start_paused = true)]
    async fn unanswered_probe_times_out_inconclusive() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind silent upstream");
        let addr = listener.local_addr().expect("silent upstream addr");
        let held = tokio::spawn(async move {
            let accepted = listener.accept().await;
            std::future::pending::<()>().await;
            drop(accepted);
        });
        let aead = aead();
        let base = Url::parse(&format!("http://{addr}/")).expect("silent upstream url");
        let record = record(&aead, UpstreamKind::AnthropicApiKey, Some(base));

        let result = check(&api(), &aead, &record, "claude-haiku-4-5").await;

        assert_eq!(result, ProbeResult::Inconclusive);
        held.abort();
    }

    #[tokio::test]
    async fn missing_or_unsafe_model_uses_discovery_never_the_raw_model() {
        let openai_models = r#"{"data":[{"id":"gpt-5"},{"id":"gpt-5-nano"}]}"#;
        let long = "m".repeat(257);
        for model in ["", "../v1/models", "a b", "x?y=1", "gpt\n", long.as_str()] {
            let (base, log) = serve(
                script(&[
                    (StatusCode::OK, openai_models),
                    (
                        StatusCode::OK,
                        r#"{"object":"response","status":"incomplete","usage":{"input_tokens":7,"output_tokens":0}}"#,
                    ),
                ]),
                None,
            )
            .await;
            let aead = aead();
            let record = record(&aead, UpstreamKind::OpenaiApiKey, Some(base));
            assert_eq!(
                check(&api(), &aead, &record, model).await,
                ProbeResult::Recovered,
                "{model:?}"
            );
            let seen = std::mem::take(&mut *log.lock().expect("log lock"));
            assert_eq!(seen.len(), 2, "{model:?}");
            assert_eq!(seen[0].method, Method::GET);
            assert_eq!(seen[0].path_and_query, "/v1/models");
            assert_eq!(json_body(&seen[1])["model"], "gpt-5-nano");
        }
        for model in ["gemini:x", "a/b"] {
            let (base, log) = fake(
                StatusCode::OK,
                Bytes::from_static(GEMINI_OK.as_bytes()),
                None,
            )
            .await;
            let aead = aead();
            let record = record(&aead, UpstreamKind::GeminiApiKey, Some(base));
            assert_eq!(
                check(&api(), &aead, &record, model).await,
                ProbeResult::Inconclusive,
                "{model:?}"
            );
            assert_eq!(only(&log).path_and_query, "/v1beta/models?pageSize=1000");
        }
    }

    #[tokio::test]
    async fn ineligible_upstreams_send_nothing() {
        let (base, log) = fake(
            StatusCode::OK,
            Bytes::from_static(GEMINI_OK.as_bytes()),
            None,
        )
        .await;
        let aead = aead();
        let api = api();

        let mut disabled = record(&aead, UpstreamKind::OpenaiApiKey, Some(base.clone()));
        disabled.enabled = false;
        let mut deleted = record(&aead, UpstreamKind::OpenaiApiKey, Some(base.clone()));
        deleted.deleted_at_unix_secs = Some(1);
        let mut wif = record(&aead, UpstreamKind::OpenaiApiKey, Some(base.clone()));
        wif.credential_mode = CredentialMode::Wif;
        let oauth = record(&aead, UpstreamKind::AnthropicOauth, Some(base.clone()));
        let mut missing_key = record(&aead, UpstreamKind::OpenaiApiKey, Some(base.clone()));
        missing_key.api_key_ciphertext = None;
        let vertex_without_config = record(&aead, UpstreamKind::VertexApiKey, Some(base.clone()));
        // A key sealed for another upstream (copied or stale row) never
        // decrypts, so it is never sent.
        let mut stale_key = record(&aead, UpstreamKind::OpenaiApiKey, Some(base.clone()));
        stale_key.api_key_ciphertext =
            record(&aead, UpstreamKind::OpenaiApiKey, None).api_key_ciphertext;
        let mut retired_master = record(&aead, UpstreamKind::AnthropicApiKey, Some(base.clone()));
        retired_master.api_key_ciphertext = Some(
            AeadService::from_master_key([7; 32])
                .encrypt(KEY.as_bytes(), retired_master.id.as_bytes())
                .expect("encrypt key"),
        );
        for record in [
            disabled,
            deleted,
            wif,
            oauth,
            missing_key,
            vertex_without_config,
            stale_key,
            retired_master,
        ] {
            assert_eq!(
                check(&api, &aead, &record, "gpt-5-mini").await,
                ProbeResult::Inconclusive
            );
        }

        assert!(log.lock().expect("log lock").is_empty());
    }
}
