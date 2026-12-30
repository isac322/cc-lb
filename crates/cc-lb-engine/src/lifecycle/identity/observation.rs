//! Resolve display identities independently of the routing and keepalive keys.
use cc_lb_request_log::HarnessIdentity;
use http::HeaderMap;
use serde_json::Value;

use super::{
    MetadataIdentity, bounded_identity, gemini_body_session_identity, header_identity,
    hermes_body_session_identity,
};
use crate::{provider_capability::ProviderCapability, request_classification::HarnessObservation};

fn id(value: &str) -> Option<String> {
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return None;
    }
    bounded_identity(value)
}

fn api_session(
    headers: &HeaderMap,
    body: Option<&Value>,
    capability: Option<ProviderCapability>,
) -> Option<String> {
    use ProviderCapability::*;
    match capability? {
        OpenaiResponses
        | OpenaiResponsesCompact
        | OpenaiResponsesInputTokens
        | XaiResponses
        | XaiResponsesCompact
        | MuseResponses
        | MuseResponsesInputTokens => body
            .and_then(crate::responses_wire::conversation_id)
            .and_then(id)
            .or_else(|| {
                matches!(capability, Some(XaiResponses | XaiResponsesCompact))
                    .then(|| header_identity(headers, "x-grok-conv-id"))
                    .flatten()
            }),
        XaiChatCompletions => header_identity(headers, "x-grok-conv-id"),
        GeminiGenerateContent | GeminiCountTokens | GeminiInteractions => {
            header_identity(headers, "x-client-session-id").or_else(|| {
                body.and_then(gemini_body_session_identity)
                    .map(|(value, _)| value)
            })
        }
        _ => None,
    }
}

fn scoped_session(harness: &str, raw: &str) -> Option<(String, &'static str)> {
    let (root, suffix, role) = match harness {
        "aside" => {
            let (root, profile) = raw.strip_prefix("aside:worker:")?.split_once(':')?;
            (root, profile, "worker")
        }
        "omp" => raw
            .split_once(":side:")
            .map(|(a, b)| (a, b, "side"))
            .or_else(|| raw.split_once(":spec:").map(|(a, b)| (a, b, "spec")))?,
        "senpi" => {
            let (root, question) = raw.split_once(":btw:")?;
            (root, question, "side")
        }
        _ => return None,
    };
    if suffix.trim().is_empty() || suffix.contains(':') {
        return None;
    }
    Some((id(root)?, role))
}

/// Parse once, before either the cache policy or the event consumes these
/// values. A wire session-id may be a cache-affinity override.
#[derive(Default)]
pub(super) struct CodexThread<'a> {
    session: Option<&'a str>,
    pub(super) thread: Option<&'a str>,
    parent: Option<&'a str>,
    pub(super) child: bool,
    pub(super) compacting: bool,
    pub(super) conflicting: bool,
}

impl<'a> CodexThread<'a> {
    pub(super) fn from_request(
        headers: &'a HeaderMap,
        body: Option<&'a Value>,
        metadata: &'a MetadataIdentity,
    ) -> Self {
        let client = body.and_then(|v| v.get("client_metadata"));
        let turn = metadata.codex_turn.as_ref();
        let valid = |v: &&str| {
            !v.trim().is_empty()
                && v.len() <= super::MAX_IDENTITY_VALUE_BYTES
                && !v.chars().any(char::is_control)
        };
        let field =
            |object: Option<&'a Value>, name: &str| object?.get(name)?.as_str().filter(valid);
        let header = |name: &str| headers.get(name)?.to_str().ok().filter(valid);
        let window_thread = header("x-codex-window-id")
            .or_else(|| field(client, "x-codex-window-id"))
            .and_then(|window| {
                let (thread, generation) = window.rsplit_once(':')?;
                generation.parse::<u64>().ok()?;
                Some(thread).filter(valid)
            });
        let mut threads = [
            field(turn, "thread_id"),
            field(client, "thread_id"),
            header("thread-id"),
            window_thread,
        ]
        .into_iter()
        .flatten();
        let thread = threads.next();
        let parent = header("x-codex-parent-thread-id")
            .or_else(|| field(turn, "parent_thread_id"))
            .or_else(|| field(client, "parent_thread_id"))
            .or_else(|| field(turn, "x-codex-parent-thread-id"))
            .or_else(|| field(client, "x-codex-parent-thread-id"));
        Self {
            session: field(turn, "session_id")
                .or_else(|| field(client, "session_id"))
                .or_else(|| field(turn, "session-id"))
                .or_else(|| field(client, "session-id")),
            thread,
            parent: parent.filter(|p| Some(*p) != thread),
            child: parent.is_some() || field(turn, "thread_source") == Some("subagent"),
            compacting: field(turn, "request_kind") == Some("compaction"),
            conflicting: (parent.is_some() && parent == thread)
                || threads.any(|id| Some(id) != thread),
        }
    }
}

pub(super) fn resolve(
    evidence: HarnessObservation,
    headers: &HeaderMap,
    body: Option<&Value>,
    capability: Option<ProviderCapability>,
    raw: Option<(&str, &str)>,
    codex: &CodexThread<'_>,
    policy_kind: Option<&str>,
) -> HarnessIdentity {
    let kind = policy_kind
        .filter(|k| *k != "unknown")
        .or(evidence.kind)
        .filter(|k| *k != "unknown");
    let mut result = HarnessIdentity {
        detection: evidence.detection.to_owned(),
        harness: evidence.harness.map(str::to_owned),
        version: evidence.version,
        source: evidence.source.map(str::to_owned),
        api_session_id: api_session(headers, body, capability),
        kind: kind.map(str::to_owned),
        kind_source: kind.map(|k| {
            if k == "count_tokens"
                || capability.is_some_and(ProviderCapability::is_compaction) && k == "compaction"
            {
                "endpoint"
            } else if evidence.kind == Some(k) {
                evidence.kind_source.unwrap_or("classifier")
            } else {
                "classifier"
            }
            .to_owned()
        }),
        ..Default::default()
    };
    let Some(harness) = evidence.harness else {
        return result;
    };
    let header = |name| header_identity(headers, name);
    match harness {
        "codex" => {
            result.session_id = codex.session.map(str::to_owned);
            result.thread_id = codex.thread.map(str::to_owned);
            result.parent_thread_id = codex.parent.map(str::to_owned);
            if codex.child {
                result.session_role = Some("subagent".to_owned());
            }
            // Custom providers can compact over the ordinary Responses endpoint.
            // The cache policy reads the same wire flag before delegation
            // metadata is handed to the event bus.
            if matches!(kind, None | Some("main" | "subagent"))
                && !headers.contains_key("x-claude-code-request-class")
            {
                if codex.compacting {
                    result.kind = Some("compaction".to_owned());
                    result.kind_source = Some("turn_metadata".to_owned());
                } else if codex.child && kind != Some("subagent") {
                    result.kind = Some("subagent".to_owned());
                    result.kind_source = Some("thread_metadata".to_owned());
                }
            }
            return result;
        }
        "muse_code" => {
            result.session_id = crate::muse::session::root_session(headers).map(|(id, _)| id);
            result.thread_id = header("x-tbh-thread-id");
            result.parent_thread_id = header("x-tbh-parent-thread-id");
            result.session_role = result
                .kind
                .clone()
                .filter(|kind| matches!(kind.as_str(), "side" | "subagent"));
            return result;
        }
        "hermes" => {
            result.session_id = header("x-hermes-session-id").or_else(|| {
                body.and_then(hermes_body_session_identity)
                    .map(|(sid, _)| sid)
            })
        }
        "opencode" => {
            result.session_id =
                header("x-opencode-session-id").or_else(|| header("x-opencode-session"))
        }
        "aside" => {
            result.session_id =
                header("x-aside-session-id").or_else(|| header("x-aside-provider-session-id"));
        }
        "claude_code" => {
            result.session_id =
                header("x-claude-code-session-id").or_else(|| header("x-claude-session-id"))
        }
        _ => {}
    }
    if let Some((raw, source)) = raw {
        if let Some((session, role)) = scoped_session(harness, raw) {
            result.session_id = Some(session);
            result.session_role = Some(role.to_owned());
            result.thread_id = id(raw);
        } else if result.session_id.is_none()
            && (matches!(
                source,
                "x-session-affinity"
                    | "x-session-id"
                    | "session_id"
                    | "session-id"
                    | "client_metadata.session_id"
            ) || harness == "omp"
                && matches!(source, "x-claude-code-session-id" | "x-claude-session-id")
                || source == "metadata.user_id"
                    && body
                        .and_then(|v| v.pointer("/metadata/user_id"))
                        .and_then(Value::as_str)
                        .is_some_and(|user| user.trim() != raw))
        {
            result.session_id = id(raw);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::request_identity_metadata;
    use super::*;
    use serde_json::json;

    #[test]
    fn codex_keeps_affinity_conversation_session_and_thread_distinct() {
        let mut headers = HeaderMap::new();
        headers.insert("originator", "codex_cli_rs".parse().unwrap());
        headers.insert("session-id", "cache-pin".parse().unwrap());
        headers.insert("x-codex-parent-thread-id", "parent".parse().unwrap());
        headers.insert("x-codex-window-id", "thread:2".parse().unwrap());
        let body =
            json!({"conversation":{"id":"conv_api"},"client_metadata":{"session_id":"logical"}});
        let result = request_identity_metadata(
            &headers,
            Some(&body),
            Some(ProviderCapability::OpenaiResponses),
        );
        assert_eq!(result.thread_id.as_deref(), Some("cache-pin"));
        let info = result.harness_identity.unwrap();
        assert_eq!(info.api_session_id.as_deref(), Some("conv_api"));
        assert_eq!(info.session_id.as_deref(), Some("logical"));
        assert_eq!(info.thread_id.as_deref(), Some("thread"));
        assert_eq!(info.parent_thread_id.as_deref(), Some("parent"));
    }

    #[test]
    fn muse_code_agents_share_the_root_session_and_keep_their_threads() {
        for (role, parent, kind, session_role) in [
            ("main", None, Some("main"), None),
            (
                "reminder:goal-reminder",
                Some("main-thread"),
                Some("side"),
                Some("side"),
            ),
            (
                "explorer",
                Some("main-thread"),
                Some("subagent"),
                Some("subagent"),
            ),
            ("explorer", None, None, None),
        ] {
            let mut headers = HeaderMap::new();
            for (name, value) in [
                ("x-client-id", "tbh:exec"),
                ("user-agent", "muse-build/1.5.1 (non-interactive)"),
                ("x-tbh-root-session-id", "root"),
                ("x-tbh-thread-id", "own-thread"),
                ("x-tbh-agent-role", role),
            ] {
                headers.insert(name, value.parse().unwrap());
            }
            if let Some(parent) = parent {
                headers.insert("x-tbh-parent-thread-id", parent.parse().unwrap());
            }
            let result = request_identity_metadata(
                &headers,
                Some(&json!({"input": "hello"})),
                Some(ProviderCapability::MuseResponses),
            );
            assert_eq!(
                result.request_kind.as_deref(),
                kind.or(Some("unknown")),
                "{role}"
            );
            let info = result.harness_identity.unwrap();
            assert_eq!(info.harness.as_deref(), Some("muse_code"), "{role}");
            assert_eq!(info.version.as_deref(), Some("1.5.1"), "{role}");
            assert_eq!(info.kind.as_deref(), kind, "{role}");
            assert_eq!(info.session_id.as_deref(), Some("root"), "{role}");
            assert_eq!(info.thread_id.as_deref(), Some("own-thread"), "{role}");
            assert_eq!(info.parent_thread_id.as_deref(), parent, "{role}");
            assert_eq!(info.session_role.as_deref(), session_role, "{role}");
        }
    }

    #[test]
    fn session_role_and_request_kind_are_independent() {
        let mut headers = HeaderMap::new();
        headers.insert("x-claude-code-session-id", "root:side:q1".parse().unwrap());
        let body = json!({"system":"You are omp's trusted coding assistant.","messages":[{"role":"user","content":"<title-request>Name this session"}]});
        let result = request_identity_metadata(
            &headers,
            Some(&body),
            Some(ProviderCapability::AnthropicMessages),
        );
        assert_eq!(result.thread_id.as_deref(), Some("root:side:q1"));
        let info = result.harness_identity.unwrap();
        assert_eq!(info.session_id.as_deref(), Some("root"));
        assert_eq!(info.session_role.as_deref(), Some("side"));
        assert_eq!(info.kind.as_deref(), Some("session_title"));
        let unrecognized = request_identity_metadata(&headers, Some(&json!({})), None)
            .harness_identity
            .unwrap();
        assert_eq!(unrecognized.harness, None);
        assert_eq!(unrecognized.session_id, None);
    }

    #[test]
    fn codex_child_can_compact_on_the_same_session_without_changing_policy() {
        let mut headers = HeaderMap::new();
        headers.insert("originator", "codex_exec".parse().unwrap());
        headers.insert("session-id", "root".parse().unwrap());
        headers.insert("thread-id", "child".parse().unwrap());
        headers.insert("x-codex-parent-thread-id", "root".parse().unwrap());
        headers.insert(
            "x-codex-turn-metadata",
            r#"{"session_id":"root","request_kind":"compaction"}"#
                .parse()
                .unwrap(),
        );
        let result = request_identity_metadata(
            &headers,
            Some(&json!({"input":"test"})),
            Some(ProviderCapability::OpenaiResponses),
        );
        assert_eq!(result.request_kind.as_deref(), Some("subagent"));
        let info = result.harness_identity.unwrap();
        assert_eq!(info.kind.as_deref(), Some("compaction"));
        assert_eq!(info.session_role.as_deref(), Some("subagent"));
        assert_eq!(info.thread_id.as_deref(), Some("child"));
        assert_eq!(info.parent_thread_id.as_deref(), Some("root"));
        assert_eq!(info.session_id.as_deref(), Some("root"));
    }

    #[test]
    fn extended_codex_metadata_does_not_expand_routing_scope() {
        let mut headers = HeaderMap::new();
        headers.insert("originator", "codex_cli_rs".parse().unwrap());
        let turn = json!({"session_id":"real-session","thread_id":"child","parent_thread_id":"parent","extra":"a".repeat(5000)});
        headers.insert("x-codex-turn-metadata", turn.to_string().parse().unwrap());
        let body = json!({"input":"hello"});
        let result = request_identity_metadata(
            &headers,
            Some(&body),
            Some(ProviderCapability::OpenaiResponses),
        );
        assert_eq!(result.thread_id, None);
        let info = result.harness_identity.unwrap();
        assert_eq!(info.session_id.as_deref(), Some("real-session"));
        assert_eq!(info.parent_thread_id.as_deref(), Some("parent"));
    }

    #[test]
    fn conversation_without_harness_is_not_a_routing_key() {
        let body = json!({"conversation":"conv_42", "prompt_cache_key":"other"});
        let result = request_identity_metadata(
            &HeaderMap::new(),
            Some(&body),
            Some(ProviderCapability::OpenaiResponses),
        );
        assert_eq!(result.thread_id, None);
        let info = result.harness_identity.unwrap();
        assert_eq!(info.api_session_id.as_deref(), Some("conv_42"));
        assert_eq!(info.harness, None);
        assert_eq!(info.session_id, None);
    }
}
