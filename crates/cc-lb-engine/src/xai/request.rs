//! xAI-specific request inspection and host eligibility helpers.

use serde_json::{Map, Value};
use url::Url;

use crate::lifecycle::routing::upstream_kind_for_candidate;
use crate::provider_capability::ProviderCapability;
use crate::responses_wire::{
    conversation_id, reasoning_effort_from_chat_body, reasoning_effort_from_responses_body,
};
use cc_lb_domain::UpstreamCandidate;
use cc_lb_storage_api::upstream::UpstreamRecord;

const DEFAULT_API_XAI_HOST: &str = "api.x.ai";
const DEFAULT_CLI_CHAT_PROXY_HOST: &str = "cli-chat-proxy.grok.com";
const MAX_INSPECT_NODES: usize = 131_072;

/// Facts extracted from a parsed xAI request body without changing client bytes.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct XaiRequestFacts {
    pub(crate) collections_search: bool,
    pub(crate) collection_ids: bool,
    pub(crate) attachment_search: bool,
    pub(crate) file_reference: bool,
    pub(crate) inspection_budget_exhausted: bool,
    pub(crate) web_search: bool,
    pub(crate) x_search: bool,
    pub(crate) code_execution: bool,
    pub(crate) mcp: bool,
    pub(crate) store_true: bool,
    pub(crate) has_previous_response_id: bool,
    pub(crate) conversation_id: Option<String>,
    pub(crate) reasoning_effort: Option<String>,
    pub(crate) agent_count: Option<u64>,
}

impl XaiRequestFacts {
    /// True for xAI collections, attachment search, and Files API references,
    /// or when inspection hits the node cap before ruling out a reference.
    pub(crate) const fn has_external_resource_ref(&self) -> bool {
        self.collections_search
            || self.collection_ids
            || self.attachment_search
            || self.file_reference
            || self.inspection_budget_exhausted
    }

    /// True when the request must be pinned to a single external-resource-owning
    /// upstream (fail-closed when inspection budget is exhausted).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn requires_external_resource_owner(&self) -> bool {
        self.has_external_resource_ref()
    }

    /// True when the request declares stateless xAI built-in tools.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) const fn has_stateless_builtin_tools(&self) -> bool {
        self.web_search || self.x_search || self.code_execution || self.mcp
    }

    /// True when the request requires `api.x.ai` (cannot be served by `cli-chat-proxy.grok.com`).
    pub(crate) const fn requires_api_host(&self) -> bool {
        self.has_external_resource_ref() || self.store_true || self.has_previous_response_id
    }
}

/// Logical upstream host target for an xAI operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum XaiTargetHost {
    Default,
    ApiHost,
}

/// Determines whether an xAI operation requires the `api.x.ai` API host or may
/// use the upstream's default host (`cli-chat-proxy.grok.com` for `XaiOauth`).
pub(crate) const fn xai_operation_target_host(
    capability: ProviderCapability,
    is_websocket: bool,
    facts: &XaiRequestFacts,
) -> XaiTargetHost {
    if is_websocket
        || matches!(
            capability,
            ProviderCapability::XaiResponsesCompact
                | ProviderCapability::XaiTts
                | ProviderCapability::XaiImageModels
        )
        || facts.requires_api_host()
    {
        XaiTargetHost::ApiHost
    } else {
        XaiTargetHost::Default
    }
}

fn is_cli_chat_proxy_host(url: &Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.trim_end_matches('.')
            .eq_ignore_ascii_case(DEFAULT_CLI_CHAT_PROXY_HOST)
    })
}

const CLI_ORIGIN: &str = "https://cli-chat-proxy.grok.com/";

/// Only allow subscription replay through Grok's stateless CLI endpoint.
pub(crate) fn is_grok_subscription(candidate: &UpstreamCandidate) -> bool {
    candidate.kind == cc_lb_domain::UpstreamKind::XaiOauth
        && candidate
            .base_url
            .as_deref()
            .is_none_or(|url| url == CLI_ORIGIN)
}

pub(crate) fn is_grok_subscription_record(record: &UpstreamRecord) -> bool {
    record.kind == cc_lb_storage_api::upstream::UpstreamKind::XaiOauth
        && record
            .base_url
            .as_ref()
            .is_none_or(|url| url.as_str() == CLI_ORIGIN)
}

fn default_cli_chat_proxy_url() -> Url {
    Url::parse(CLI_ORIGIN).expect("valid default xAI OAuth URL")
}

/// Resolves the upstream base URL for a concrete xAI request.
///
/// - Preserves any explicit non-default custom `base_url` whose host is not
///   `cli-chat-proxy.grok.com` (for example `*.api.x.ai` or `127.0.0.1` mocks).
/// - For `XaiOauth` with `None` or `cli-chat-proxy.grok.com`: routes `ApiHost`
///   operations to `api_fallback_origin` (`https://api.x.ai/`) and `Default`
///   operations to `cli-chat-proxy.grok.com` (`configured_base_url` or default).
/// - For `XaiApiKey`: returns `configured_base_url` or `api_fallback_origin`.
pub(crate) fn resolve_xai_base_url(
    kind: cc_lb_domain::UpstreamKind,
    configured_base_url: Option<&Url>,
    target: XaiTargetHost,
    api_fallback_origin: &Url,
) -> Url {
    match kind {
        cc_lb_domain::UpstreamKind::XaiOauth => match configured_base_url {
            Some(url) if !is_cli_chat_proxy_host(url) => url.clone(),
            maybe_cli_url => match target {
                XaiTargetHost::ApiHost => api_fallback_origin.clone(),
                XaiTargetHost::Default => maybe_cli_url
                    .cloned()
                    .unwrap_or_else(default_cli_chat_proxy_url),
            },
        },
        cc_lb_domain::UpstreamKind::XaiApiKey => configured_base_url
            .cloned()
            .unwrap_or_else(|| api_fallback_origin.clone()),
        _ => configured_base_url
            .cloned()
            .unwrap_or_else(|| api_fallback_origin.clone()),
    }
}

/// Structured facts extracted once from an xAI `/v1/images/generations` request body.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct XaiImageRequestFacts {
    pub(crate) deferred: bool,
    pub(crate) image_count: u64,
    pub(crate) quality: Option<String>,
    pub(crate) resolution: Option<String>,
    pub(crate) size: Option<String>,
}

impl Default for XaiImageRequestFacts {
    fn default() -> Self {
        Self {
            deferred: false,
            image_count: 1,
            quality: None,
            resolution: None,
            size: None,
        }
    }
}

/// Inspects an already-parsed xAI request body.
#[cfg(test)]
pub(crate) fn inspect_xai_request(
    capability: ProviderCapability,
    value: Option<&Value>,
) -> XaiRequestFacts {
    inspect_xai_request_with_raw_bytes(capability, value, None)
}

/// Inspects an already-parsed xAI request body. For conversation bodies, uses
/// raw bytes to rule out `file_id` references if the AST scan hits its node cap.
pub(crate) fn inspect_xai_request_with_raw_bytes(
    capability: ProviderCapability,
    value: Option<&Value>,
    raw_bytes: Option<&[u8]>,
) -> XaiRequestFacts {
    let mut facts = XaiRequestFacts::default();
    match capability {
        ProviderCapability::XaiImages | ProviderCapability::XaiVideos => {
            facts.file_reference = value.is_some_and(|body| media_has_file_input(capability, body));
            return facts;
        }
        ProviderCapability::XaiResponses
        | ProviderCapability::XaiResponsesCompact
        | ProviderCapability::XaiChatCompletions => {}
        _ => return facts,
    }
    let Some(object) = value.and_then(Value::as_object) else {
        return facts;
    };
    let root = value.expect("object came from Some(value)");

    facts.store_true = object.get("store").and_then(Value::as_bool) == Some(true);
    facts.has_previous_response_id = object
        .get("previous_response_id")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty());
    facts.conversation_id = conversation_id(root).map(str::to_owned);
    facts.reasoning_effort = match capability {
        ProviderCapability::XaiChatCompletions => reasoning_effort_from_chat_body(root),
        ProviderCapability::XaiResponses | ProviderCapability::XaiResponsesCompact => {
            reasoning_effort_from_responses_body(root)
        }
        _ => None,
    };
    facts.agent_count = object.get("agent_count").and_then(Value::as_u64);

    if has_non_empty_collection_ids(object.get("collection_ids")) {
        facts.collection_ids = true;
    }

    if let Some(tools) = object.get("tools").and_then(Value::as_array) {
        for tool in tools {
            let Some(tool_obj) = tool.as_object() else {
                continue;
            };
            if has_non_empty_collection_ids(tool_obj.get("collection_ids")) {
                facts.collection_ids = true;
            }
            match tool_obj.get("type").and_then(Value::as_str) {
                Some("collections_search") => facts.collections_search = true,
                Some("attachment_search") => facts.attachment_search = true,
                Some("web_search" | "web_search_preview") => facts.web_search = true,
                Some("x_search") => facts.x_search = true,
                Some("code_execution") => facts.code_execution = true,
                Some("mcp") => facts.mcp = true,
                _ => {}
            }
        }
    }

    let content_root = match capability {
        ProviderCapability::XaiChatCompletions => object.get("messages"),
        ProviderCapability::XaiResponses | ProviderCapability::XaiResponsesCompact => {
            object.get("input")
        }
        _ => None,
    };
    if let Some(content_root) = content_root {
        match contains_typed_file_reference(content_root, MAX_INSPECT_NODES) {
            FileReferenceScan::Found => facts.file_reference = true,
            FileReferenceScan::NotFound => {}
            FileReferenceScan::BudgetExhausted => {
                // Fail closed unless raw request bytes prove no `file_id` key can exist.
                if raw_bytes.is_none_or(raw_bytes_may_contain_file_id) {
                    facts.inspection_budget_exhausted = true;
                }
            }
        }
    }

    facts
}

fn is_server_side_tool_type(tool_type: &str) -> bool {
    matches!(
        tool_type,
        "collections_search"
            | "attachment_search"
            | "web_search"
            | "web_search_preview"
            | "x_search"
            | "code_execution"
            | "mcp"
    )
}

fn search_parameters_active(object: &Map<String, Value>) -> bool {
    object
        .get("search_parameters")
        .and_then(Value::as_object)
        .is_some_and(|params| {
            !matches!(
                params.get("mode").and_then(Value::as_str),
                Some(mode) if mode.eq_ignore_ascii_case("off")
            )
        })
}

/// Returns `true` when an xAI Responses / Compact / Chat Completions request asks
/// for server-side tools whose per-invocation cost cannot be bounded before dispatch.
pub(crate) fn requests_unbounded_server_side_tools(
    capability: ProviderCapability,
    value: Option<&Value>,
) -> bool {
    if !matches!(
        capability,
        ProviderCapability::XaiResponses
            | ProviderCapability::XaiResponsesCompact
            | ProviderCapability::XaiChatCompletions
    ) {
        return false;
    }
    let Some(object) = value.and_then(Value::as_object) else {
        return false;
    };
    if has_non_empty_collection_ids(object.get("collection_ids")) {
        return true;
    }
    if capability == ProviderCapability::XaiChatCompletions && search_parameters_active(object) {
        return true;
    }
    object
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools.iter().filter_map(Value::as_object).any(|tool_obj| {
                has_non_empty_collection_ids(tool_obj.get("collection_ids"))
                    || tool_obj
                        .get("type")
                        .and_then(Value::as_str)
                        .is_some_and(is_server_side_tool_type)
            })
        })
}

fn normalized_optional_str(object: &Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
}

/// Inspects an already-parsed xAI `/v1/images/generations` body.
pub(crate) fn inspect_xai_image_request(value: Option<&Value>) -> XaiImageRequestFacts {
    let Some(object) = value.and_then(Value::as_object) else {
        return XaiImageRequestFacts::default();
    };
    let deferred = object.get("deferred").and_then(Value::as_bool) == Some(true);
    let image_count = object
        .get("n")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .unwrap_or(1);
    XaiImageRequestFacts {
        deferred,
        image_count,
        quality: normalized_optional_str(object, "quality"),
        resolution: normalized_optional_str(object, "resolution"),
        size: normalized_optional_str(object, "size"),
    }
}

/// Resolves the effective host for an xAI upstream kind, applying provider defaults
/// when `base_url` is unset.
pub(crate) fn resolved_xai_host(
    kind: cc_lb_domain::UpstreamKind,
    base_url_host: Option<&str>,
) -> Option<&str> {
    if let Some(host) = base_url_host {
        let trimmed = host.trim_end_matches('.');
        return (!trimmed.is_empty()).then_some(trimmed);
    }
    match kind {
        cc_lb_domain::UpstreamKind::XaiApiKey => Some(DEFAULT_API_XAI_HOST),
        cc_lb_domain::UpstreamKind::XaiOauth => Some(DEFAULT_CLI_CHAT_PROXY_HOST),
        _ => None,
    }
}

/// Returns whether an xAI upstream with `kind` and optional `base_url_host` is
/// eligible for API-host-only operations (WebSocket, `store: true`, external
/// resources, and `/v1/images/generations` + `/v1/image-generation-models`).
pub(crate) fn xai_host_eligible(
    kind: cc_lb_domain::UpstreamKind,
    base_url_host: Option<&str>,
) -> bool {
    let Some(host) = resolved_xai_host(kind, base_url_host) else {
        return false;
    };
    match kind {
        cc_lb_domain::UpstreamKind::XaiApiKey => {
            !host.eq_ignore_ascii_case(DEFAULT_CLI_CHAT_PROXY_HOST)
        }
        cc_lb_domain::UpstreamKind::XaiOauth => {
            let lower = host.to_ascii_lowercase();
            lower == DEFAULT_API_XAI_HOST
                || lower
                    .strip_suffix(".api.x.ai")
                    .is_some_and(|sub| !sub.is_empty())
        }
        _ => false,
    }
}

pub(crate) fn xai_candidate_host_eligible(candidate: &UpstreamCandidate) -> bool {
    let parsed = candidate
        .base_url
        .as_deref()
        .and_then(|url| Url::parse(url).ok());
    xai_host_eligible(candidate.kind, parsed.as_ref().and_then(Url::host_str))
}

pub(crate) fn xai_record_host_eligible(record: &UpstreamRecord) -> bool {
    xai_host_eligible(
        upstream_kind_for_candidate(record.kind),
        record.base_url.as_ref().and_then(Url::host_str),
    )
}

/// Returns whether an xAI upstream is eligible for `ApiHost` operations that
/// do not pin external account resources (`XaiResponsesCompact`, WS, `XaiTts`,
/// `XaiImageModels`, `store: true`, `has_previous_response_id`). Default
/// `XaiOauth` (`None` / `cli-chat-proxy.grok.com`) is eligible because
/// `resolve_xai_base_url` routes those requests to `api.x.ai`; `XaiApiKey`
/// explicitly set to `cli-chat-proxy.grok.com` remains ineligible.
pub(crate) fn xai_api_host_operation_eligible(
    kind: cc_lb_domain::UpstreamKind,
    base_url_host: Option<&str>,
) -> bool {
    let Some(host) = resolved_xai_host(kind, base_url_host) else {
        return false;
    };
    match kind {
        cc_lb_domain::UpstreamKind::XaiApiKey => {
            !host.eq_ignore_ascii_case(DEFAULT_CLI_CHAT_PROXY_HOST)
        }
        cc_lb_domain::UpstreamKind::XaiOauth => true,
        _ => false,
    }
}

pub(crate) fn xai_candidate_api_host_eligible(candidate: &UpstreamCandidate) -> bool {
    let parsed = candidate
        .base_url
        .as_deref()
        .and_then(|url| Url::parse(url).ok());
    xai_api_host_operation_eligible(candidate.kind, parsed.as_ref().and_then(Url::host_str))
}

pub(crate) fn xai_record_api_host_eligible(record: &UpstreamRecord) -> bool {
    xai_api_host_operation_eligible(
        upstream_kind_for_candidate(record.kind),
        record.base_url.as_ref().and_then(Url::host_str),
    )
}

fn has_non_empty_collection_ids(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Array(items)) => items
            .iter()
            .any(|item| item.as_str().is_some_and(|id| !id.is_empty())),
        Some(Value::String(id)) => !id.is_empty(),
        _ => false,
    }
}

fn has_non_empty_file_id(object: &Map<String, Value>) -> bool {
    object
        .get("file_id")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty())
}

fn media_file_input(value: &Value) -> bool {
    value.as_object().is_some_and(has_non_empty_file_id)
}

fn media_inputs(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}

fn media_has_file_input(capability: ProviderCapability, body: &Value) -> bool {
    body.get("image").is_some_and(media_file_input)
        || if capability == ProviderCapability::XaiImages {
            media_inputs(body.get("images")).any(media_file_input)
        } else {
            body.get("video").is_some_and(media_file_input)
                || body.get("last_frame").is_some_and(media_file_input)
                || media_inputs(body.get("reference_images")).any(media_file_input)
                || media_inputs(body.get("keyframes"))
                    .any(|frame| frame.get("image").is_some_and(media_file_input))
        }
}

fn is_typed_file_object(object: &Map<String, Value>) -> bool {
    match object.get("type").and_then(Value::as_str) {
        Some("input_file" | "input_image") => has_non_empty_file_id(object),
        Some("file") => {
            has_non_empty_file_id(object)
                || object
                    .get("file")
                    .and_then(Value::as_object)
                    .is_some_and(has_non_empty_file_id)
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FileReferenceScan {
    Found,
    NotFound,
    BudgetExhausted,
}

fn raw_bytes_may_contain_file_id(raw: &[u8]) -> bool {
    if raw.windows(7).any(|window| window == b"file_id") {
        return true;
    }
    raw.windows(6).any(|window| {
        window[0] == b'\\'
            && window[1].eq_ignore_ascii_case(&b'u')
            && window[2..4] == *b"00"
            && (window[4..6].eq_ignore_ascii_case(b"66")
                || window[4..6].eq_ignore_ascii_case(b"69")
                || window[4..6].eq_ignore_ascii_case(b"6c")
                || window[4..6].eq_ignore_ascii_case(b"65")
                || window[4..6].eq_ignore_ascii_case(b"5f")
                || window[4..6].eq_ignore_ascii_case(b"64"))
    })
}

fn contains_typed_file_reference(root: &Value, max_nodes: usize) -> FileReferenceScan {
    let mut stack = Vec::with_capacity(64);
    stack.push(root);
    let mut inspected = 0_usize;

    while let Some(value) = stack.pop() {
        if inspected >= max_nodes {
            return FileReferenceScan::BudgetExhausted;
        }
        inspected += 1;

        match value {
            Value::Array(items) => {
                for item in items.iter().rev() {
                    if matches!(item, Value::Array(_) | Value::Object(_)) {
                        stack.push(item);
                    }
                }
            }
            Value::Object(object) => {
                if is_typed_file_object(object) {
                    return FileReferenceScan::Found;
                }
                for (key, child) in object {
                    // Annotations and schema definitions are never input file attachments.
                    if matches!(
                        key.as_str(),
                        "annotations" | "parameters" | "input_schema" | "metadata"
                    ) {
                        continue;
                    }
                    if matches!(child, Value::Array(_) | Value::Object(_)) {
                        stack.push(child);
                    }
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }
    FileReferenceScan::NotFound
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_lb_domain::UpstreamKind;
    use serde_json::json;

    #[test]
    fn media_file_references_require_external_resource_ownership() {
        use ProviderCapability::{XaiImages, XaiVideos};

        for (capability, body) in [
            (XaiImages, json!({"image": {"file_id": "file_image"}})),
            (XaiImages, json!({"images": [{"file_id": "file_image"}]})),
            (XaiVideos, json!({"image": {"file_id": "file_first_frame"}})),
            (
                XaiVideos,
                json!({"last_frame": {"file_id": "file_last_frame"}}),
            ),
            (
                XaiVideos,
                json!({"reference_images": [{"file_id": "file_reference"}]}),
            ),
            (
                XaiVideos,
                json!({"keyframes": [{"timestamp_s": 2, "image": {"file_id": "file_mid_frame"}}]}),
            ),
            (XaiVideos, json!({"video": {"file_id": "file_video"}})),
        ] {
            let facts = inspect_xai_request(capability, Some(&body));
            assert!(facts.has_external_resource_ref(), "{capability:?}: {body}");
        }

        for (capability, body) in [
            (
                XaiImages,
                json!({"image": {"url": "data:image/png;base64,AA=="}}),
            ),
            (
                XaiImages,
                json!({"reference_images": [{"file_id": "file_wrong_shape"}]}),
            ),
            (
                XaiVideos,
                json!({"video": {"url": "https://example.com/video.mp4"}}),
            ),
            (
                XaiVideos,
                json!({"reference_images": [{"file_id": ""}, {"file_id": null}, {"file_id": 123}]}),
            ),
            (
                XaiVideos,
                json!({"keyframes": [{"file_id": "file_wrong_shape"}]}),
            ),
            (
                XaiVideos,
                json!({"reference_audios": [{"file_id": "file_wrong_shape"}]}),
            ),
            (XaiVideos, json!({"file_id": "file_wrong_shape"})),
        ] {
            let facts = inspect_xai_request(capability, Some(&body));
            assert!(!facts.has_external_resource_ref(), "{capability:?}: {body}");
        }
    }

    #[test]
    fn host_eligibility_applies_defaults_and_strict_api_xai_subdomains() {
        assert!(!xai_host_eligible(UpstreamKind::XaiOauth, None));
        assert!(!xai_host_eligible(
            UpstreamKind::XaiOauth,
            Some("cli-chat-proxy.grok.com")
        ));
        assert!(!xai_host_eligible(
            UpstreamKind::XaiOauth,
            Some("evilapi.x.ai")
        ));
        assert!(!xai_host_eligible(
            UpstreamKind::XaiOauth,
            Some(".api.x.ai")
        ));
        assert!(xai_host_eligible(UpstreamKind::XaiOauth, Some("api.x.ai")));
        assert!(xai_host_eligible(UpstreamKind::XaiOauth, Some("API.X.AI.")));
        assert!(xai_host_eligible(
            UpstreamKind::XaiOauth,
            Some("us-east-1.api.x.ai.")
        ));

        assert!(xai_host_eligible(UpstreamKind::XaiApiKey, None));
        assert!(xai_host_eligible(
            UpstreamKind::XaiApiKey,
            Some("custom-gateway.example.com")
        ));
        assert!(!xai_host_eligible(
            UpstreamKind::XaiApiKey,
            Some("cli-chat-proxy.grok.com")
        ));
        assert!(!xai_host_eligible(
            UpstreamKind::XaiApiKey,
            Some("CLI-CHAT-PROXY.GROK.COM.")
        ));
        assert!(!xai_host_eligible(
            UpstreamKind::OpenaiApiKey,
            Some("api.x.ai")
        ));
    }

    #[test]
    fn inspects_external_resources_and_ignores_text_schemas_and_annotations() {
        let benign = json!({
            "model": "grok-4.7",
            "store": false,
            "agent_count": 4,
            "reasoning": {"effort": "high"},
            "tools": [
                {"type": "web_search"},
                {"type": "x_search"},
                {"type": "code_execution"},
                {"type": "mcp", "server_label": "docs"},
                {
                    "type": "function",
                    "name": "collections_search",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "collection_ids": {"type": "array"},
                            "file_id": {"type": "string"}
                        }
                    }
                }
            ],
            "input": [
                {
                    "role": "user",
                    "content": [
                        {"type": "input_text", "text": "collections_search attachment_search input_file file_id=file_1"},
                        {"type": "input_file", "file_url": "https://example.com/a.pdf"}
                    ]
                },
                {
                    "role": "assistant",
                    "content": [
                        {
                            "type": "output_text",
                            "text": "cited",
                            "annotations": [
                                {"type": "file_citation", "file_id": "file_from_annotation"}
                            ]
                        }
                    ]
                }
            ]
        });
        let facts = inspect_xai_request(ProviderCapability::XaiResponses, Some(&benign));
        assert!(!facts.has_external_resource_ref());
        assert!(!facts.requires_api_host());
        assert!(facts.has_stateless_builtin_tools());
        assert!(facts.web_search && facts.x_search && facts.code_execution && facts.mcp);
        assert_eq!(facts.agent_count, Some(4));
        assert_eq!(facts.reasoning_effort.as_deref(), Some("high"));

        let collections = json!({
            "model": "grok-4.7",
            "tools": [{"type": "collections_search", "collection_ids": ["col_1"]}]
        });
        let facts = inspect_xai_request(ProviderCapability::XaiResponses, Some(&collections));
        assert!(facts.collections_search);
        assert!(facts.collection_ids);
        assert!(facts.has_external_resource_ref());
        assert!(facts.requires_api_host());

        let attachment = json!({
            "model": "grok-4.7",
            "tools": [{"type": "attachment_search"}]
        });
        let facts = inspect_xai_request(ProviderCapability::XaiResponses, Some(&attachment));
        assert!(facts.attachment_search);
        assert!(facts.has_external_resource_ref());

        let input_file = json!({
            "model": "grok-4.7",
            "input": [{"role": "user", "content": [{"type": "input_file", "file_id": "file_123"}]}]
        });
        let facts = inspect_xai_request(ProviderCapability::XaiResponses, Some(&input_file));
        assert!(facts.file_reference);
        assert!(facts.has_external_resource_ref());

        let chat_file = json!({
            "model": "grok-4.7",
            "reasoning_effort": "medium",
            "messages": [{"role": "user", "content": [{"type": "file", "file": {"file_id": "file_456"}}]}]
        });
        let facts = inspect_xai_request(ProviderCapability::XaiChatCompletions, Some(&chat_file));
        assert!(facts.file_reference);
        assert!(facts.has_external_resource_ref());
        assert_eq!(facts.reasoning_effort.as_deref(), Some("medium"));
    }

    #[test]
    fn inspects_xai_image_request_deferred_count_and_matrix_options() {
        let default_req = json!({"model": "grok-imagine-image", "prompt": "a cat"});
        assert_eq!(
            inspect_xai_image_request(Some(&default_req)),
            XaiImageRequestFacts {
                deferred: false,
                image_count: 1,
                quality: None,
                resolution: None,
                size: None,
            }
        );

        let deferred_multi = json!({
            "model": "grok-imagine-image",
            "prompt": "a cat",
            "deferred": true,
            "n": 3,
            "quality": " HIGH ",
            "resolution": "2K",
            "size": "1024X1024"
        });
        assert_eq!(
            inspect_xai_image_request(Some(&deferred_multi)),
            XaiImageRequestFacts {
                deferred: true,
                image_count: 3,
                quality: Some("high".to_owned()),
                resolution: Some("2k".to_owned()),
                size: Some("1024x1024".to_owned()),
            }
        );
    }

    #[test]
    fn handles_large_benign_payloads_and_fails_closed_only_when_unproven() {
        // 1. A 20k-item benign conversation without file refs stays well within MAX_INSPECT_NODES.
        let benign_20k_items: Vec<Value> = (0..20_000)
            .map(|i| json!({"role": "user", "content": [{"type": "input_text", "text": i}]}))
            .collect();
        let benign_20k = json!({
            "model": "grok-4.7",
            "input": benign_20k_items,
        });
        let facts_20k = inspect_xai_request(ProviderCapability::XaiResponses, Some(&benign_20k));
        assert!(!facts_20k.file_reference);
        assert!(!facts_20k.inspection_budget_exhausted);
        assert!(!facts_20k.requires_external_resource_owner());

        // 2. Exceeding MAX_INSPECT_NODES (131_072 containers) WITH raw bytes free of `file_id`
        //    proves resource absence without blocking benign huge conversations.
        let benign_huge_items: Vec<Value> = (0..45_000)
            .map(|i| json!({"role": "user", "content": [{"type": "input_text", "text": i}]}))
            .collect();
        let benign_huge = json!({
            "model": "grok-4.7",
            "input": benign_huge_items,
        });
        let benign_huge_bytes = serde_json::to_vec(&benign_huge).unwrap();
        let facts_huge_raw = inspect_xai_request_with_raw_bytes(
            ProviderCapability::XaiResponses,
            Some(&benign_huge),
            Some(&benign_huge_bytes),
        );
        assert!(!facts_huge_raw.file_reference);
        assert!(!facts_huge_raw.inspection_budget_exhausted);
        assert!(!facts_huge_raw.requires_external_resource_owner());

        // 3. Exceeding MAX_INSPECT_NODES without raw bytes OR with `file_id` present
        //    fails closed cleanly.
        let facts_huge_no_raw =
            inspect_xai_request(ProviderCapability::XaiResponses, Some(&benign_huge));
        assert!(facts_huge_no_raw.inspection_budget_exhausted);
        assert!(facts_huge_no_raw.requires_external_resource_owner());

        let mut past_budget_items: Vec<Value> = (0..45_000)
            .map(|i| json!({"role": "user", "content": [{"type": "input_text", "text": i}]}))
            .collect();
        past_budget_items.push(json!({"type": "input_file", "file_id": "file_hidden"}));
        let hidden_file = json!({
            "model": "grok-4.7",
            "input": past_budget_items,
        });
        let hidden_bytes = serde_json::to_vec(&hidden_file).unwrap();
        let facts_hidden = inspect_xai_request_with_raw_bytes(
            ProviderCapability::XaiResponses,
            Some(&hidden_file),
            Some(&hidden_bytes),
        );
        assert!(facts_hidden.inspection_budget_exhausted);
        assert!(facts_hidden.requires_external_resource_owner());
        assert!(facts_hidden.has_external_resource_ref());
        assert!(facts_hidden.requires_api_host());

        // 4. Unicode-escaped `"fil\u0065_id"` hidden past MAX_INSPECT_NODES also fails closed.
        let mut escaped_items: Vec<Value> = (0..45_000)
            .map(|i| json!({"role": "user", "content": [{"type": "input_text", "text": i}]}))
            .collect();
        escaped_items.push(json!("__ESCAPE_MARKER__"));
        let escaped_raw = serde_json::to_string(&json!({
            "model": "grok-4.7",
            "input": escaped_items,
        }))
        .unwrap()
        .replace(
            r#""__ESCAPE_MARKER__""#,
            r#"{"type":"input_file","fil\u0065_id":"file_esc"}"#,
        )
        .into_bytes();
        let escaped_value: Value = serde_json::from_slice(&escaped_raw).unwrap();
        let facts_escaped = inspect_xai_request_with_raw_bytes(
            ProviderCapability::XaiResponses,
            Some(&escaped_value),
            Some(&escaped_raw),
        );
        assert!(facts_escaped.inspection_budget_exhausted);
        assert!(facts_escaped.requires_external_resource_owner());
        assert!(facts_escaped.has_external_resource_ref());
        assert!(facts_escaped.requires_api_host());
    }

    #[test]
    fn operation_target_host_and_base_url_resolver_follow_1a_2a_contract() {
        let api_fallback = Url::parse("https://api.x.ai/").unwrap();
        let cli_default = Url::parse("https://cli-chat-proxy.grok.com/").unwrap();
        let regional_oauth = Url::parse("https://us-east-1.api.x.ai/").unwrap();
        let mock_local = Url::parse("http://127.0.0.1:8080/").unwrap();

        let default_facts = XaiRequestFacts::default();
        assert_eq!(
            xai_operation_target_host(ProviderCapability::XaiResponses, false, &default_facts),
            XaiTargetHost::Default
        );
        assert_eq!(
            xai_operation_target_host(
                ProviderCapability::XaiChatCompletions,
                false,
                &default_facts
            ),
            XaiTargetHost::Default
        );
        assert_eq!(
            xai_operation_target_host(ProviderCapability::XaiModels, false, &default_facts),
            XaiTargetHost::Default
        );
        assert_eq!(
            xai_operation_target_host(ProviderCapability::XaiImages, false, &default_facts),
            XaiTargetHost::Default
        );
        assert_eq!(
            xai_operation_target_host(ProviderCapability::XaiVideos, false, &default_facts),
            XaiTargetHost::Default
        );
        assert_eq!(
            xai_operation_target_host(ProviderCapability::XaiVideoPoll, false, &default_facts),
            XaiTargetHost::Default
        );

        for cap in [
            ProviderCapability::XaiResponsesCompact,
            ProviderCapability::XaiTts,
            ProviderCapability::XaiImageModels,
        ] {
            assert_eq!(
                xai_operation_target_host(cap, false, &default_facts),
                XaiTargetHost::ApiHost,
                "{cap:?}"
            );
        }
        assert_eq!(
            xai_operation_target_host(ProviderCapability::XaiResponses, true, &default_facts),
            XaiTargetHost::ApiHost
        );

        let store_facts = XaiRequestFacts {
            store_true: true,
            ..Default::default()
        };
        assert_eq!(
            xai_operation_target_host(ProviderCapability::XaiResponses, false, &store_facts),
            XaiTargetHost::ApiHost
        );

        let prev_facts = XaiRequestFacts {
            has_previous_response_id: true,
            ..Default::default()
        };
        assert_eq!(
            xai_operation_target_host(ProviderCapability::XaiResponses, false, &prev_facts),
            XaiTargetHost::ApiHost
        );
        assert!(prev_facts.requires_api_host());

        let ext_facts = XaiRequestFacts {
            collections_search: true,
            ..Default::default()
        };
        assert_eq!(
            xai_operation_target_host(ProviderCapability::XaiResponses, false, &ext_facts),
            XaiTargetHost::ApiHost
        );

        // Default XaiOauth (None or cli-chat-proxy.grok.com) switches by target.
        for configured in [None, Some(&cli_default)] {
            assert_eq!(
                resolve_xai_base_url(
                    UpstreamKind::XaiOauth,
                    configured,
                    XaiTargetHost::Default,
                    &api_fallback
                ),
                cli_default
            );
            assert_eq!(
                resolve_xai_base_url(
                    UpstreamKind::XaiOauth,
                    configured,
                    XaiTargetHost::ApiHost,
                    &api_fallback
                ),
                api_fallback
            );
        }
        // Custom non-cli-chat-proxy URLs are preserved for both targets.
        for custom in [&regional_oauth, &mock_local] {
            for kind in [UpstreamKind::XaiOauth, UpstreamKind::XaiApiKey] {
                for target in [XaiTargetHost::Default, XaiTargetHost::ApiHost] {
                    assert_eq!(
                        resolve_xai_base_url(kind, Some(custom), target, &api_fallback),
                        *custom
                    );
                }
            }
        }
        assert_eq!(
            resolve_xai_base_url(
                UpstreamKind::XaiApiKey,
                None,
                XaiTargetHost::Default,
                &api_fallback
            ),
            api_fallback
        );

        // ApiHost operation eligibility allows default XaiOauth, while rejecting XaiApiKey on cli-chat-proxy.
        assert!(xai_api_host_operation_eligible(
            UpstreamKind::XaiOauth,
            None
        ));
        assert!(xai_api_host_operation_eligible(
            UpstreamKind::XaiOauth,
            Some("cli-chat-proxy.grok.com")
        ));
        assert!(xai_api_host_operation_eligible(
            UpstreamKind::XaiOauth,
            Some("127.0.0.1")
        ));
        assert!(!xai_api_host_operation_eligible(
            UpstreamKind::XaiApiKey,
            Some("cli-chat-proxy.grok.com")
        ));
        assert!(xai_api_host_operation_eligible(
            UpstreamKind::XaiApiKey,
            None
        ));
        // External-resource owner eligibility continues to strictly exclude default XaiOauth.
        assert!(!xai_host_eligible(UpstreamKind::XaiOauth, None));
        assert!(!xai_host_eligible(
            UpstreamKind::XaiOauth,
            Some("cli-chat-proxy.grok.com")
        ));
    }
}
