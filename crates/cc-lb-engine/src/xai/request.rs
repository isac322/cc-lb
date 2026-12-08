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
const MAX_INSPECT_NODES: usize = 16_384;

/// Structured facts extracted once from a parsed xAI Responses or Chat Completions
/// request body without mutating or stripping raw client bytes.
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
    /// True when the request references account-owned xAI external resources
    /// (`collections_search` / `collection_ids`, `attachment_search`, or typed
    /// `input_file` / `file_id` attachments), or when payload inspection hits
    /// the node cap before proving the payload resource-free.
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
        self.has_external_resource_ref() || self.store_true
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

/// Inspects an already-parsed xAI Responses / Compact / Chat Completions body.
pub(crate) fn inspect_xai_request(
    capability: ProviderCapability,
    value: Option<&Value>,
) -> XaiRequestFacts {
    let mut facts = XaiRequestFacts::default();
    if !matches!(
        capability,
        ProviderCapability::XaiResponses
            | ProviderCapability::XaiResponsesCompact
            | ProviderCapability::XaiChatCompletions
    ) {
        return facts;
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
                Some("web_search") => facts.web_search = true,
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
        let mut remaining_nodes = MAX_INSPECT_NODES;
        match contains_typed_file_reference(content_root, &mut remaining_nodes) {
            FileReferenceScan::Found => facts.file_reference = true,
            FileReferenceScan::NotFound => {}
            FileReferenceScan::BudgetExhausted => facts.inspection_budget_exhausted = true,
        }
    }

    facts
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

fn contains_typed_file_reference(value: &Value, remaining_nodes: &mut usize) -> FileReferenceScan {
    if *remaining_nodes == 0 {
        return FileReferenceScan::BudgetExhausted;
    }
    *remaining_nodes -= 1;
    match value {
        Value::Array(items) => {
            for item in items {
                match contains_typed_file_reference(item, remaining_nodes) {
                    FileReferenceScan::Found => return FileReferenceScan::Found,
                    FileReferenceScan::BudgetExhausted => {
                        return FileReferenceScan::BudgetExhausted;
                    }
                    FileReferenceScan::NotFound => {}
                }
            }
            FileReferenceScan::NotFound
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
                    match contains_typed_file_reference(child, remaining_nodes) {
                        FileReferenceScan::Found => return FileReferenceScan::Found,
                        FileReferenceScan::BudgetExhausted => {
                            return FileReferenceScan::BudgetExhausted;
                        }
                        FileReferenceScan::NotFound => {}
                    }
                }
            }
            FileReferenceScan::NotFound
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            FileReferenceScan::NotFound
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_lb_domain::UpstreamKind;
    use serde_json::json;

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
    fn fails_closed_when_node_inspection_budget_is_exhausted() {
        // 1. Deep filler exceeding MAX_INSPECT_NODES (16_384) without any file reference.
        let filler_items: Vec<Value> = (0..17_000).map(|i| json!(i)).collect();
        let deep_filler = json!({
            "model": "grok-4.7",
            "input": filler_items,
        });
        let facts = inspect_xai_request(ProviderCapability::XaiResponses, Some(&deep_filler));
        assert!(!facts.file_reference);
        assert!(facts.inspection_budget_exhausted);
        assert!(facts.requires_external_resource_owner());
        assert!(facts.has_external_resource_ref());
        assert!(facts.requires_api_host());

        // 2. A typed file reference hidden past the 16_384-node budget still fails closed.
        let mut past_budget_items: Vec<Value> = (0..17_000).map(|i| json!(i)).collect();
        past_budget_items.push(json!({"type": "input_file", "file_id": "file_hidden"}));
        let hidden_file = json!({
            "model": "grok-4.7",
            "input": past_budget_items,
        });
        let facts_hidden =
            inspect_xai_request(ProviderCapability::XaiResponses, Some(&hidden_file));
        assert!(facts_hidden.inspection_budget_exhausted);
        assert!(facts_hidden.requires_external_resource_owner());
        assert!(facts_hidden.has_external_resource_ref());
        assert!(facts_hidden.requires_api_host());
    }
}
