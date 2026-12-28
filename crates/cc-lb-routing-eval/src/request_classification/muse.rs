use http::HeaderMap;

use super::ClientRequestKind;

/// Whether the request identifies itself as Muse Code.
///
/// This is not proof of a genuine client; Meta makes that decision.
pub fn is_muse_code_client(headers: &HeaderMap) -> bool {
    let starts_with = |name: &str, prefix: &str| {
        headers
            .get(name)
            .is_some_and(|value| value.as_bytes().starts_with(prefix.as_bytes()))
    };
    starts_with("x-client-id", "tbh:") && starts_with("user-agent", "muse-")
}

/// Kind and its evidence for a request already identified as Muse Code.
///
/// Reminder agents also send a parent thread, so a known role wins over it.
pub(crate) fn header_kind(headers: &HeaderMap) -> Option<(ClientRequestKind, &'static str)> {
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    match header("x-tbh-agent-role") {
        Some("main") => Some((ClientRequestKind::Main, "kind_header")),
        Some(role) if role.starts_with("reminder:") => {
            Some((ClientRequestKind::Side, "kind_header"))
        }
        _ => header("x-tbh-parent-thread-id")
            .map(|_| (ClientRequestKind::Subagent, "parent_thread_header")),
    }
}

#[cfg(test)]
mod tests {
    use http::{HeaderMap, HeaderValue};
    use serde_json::json;

    use super::super::classify_and_observe_harness;

    const MUSE_AGENT: &str = "muse-build/1.5.1 (non-interactive; macos-aarch64; build abc)";

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (
                    http::HeaderName::from_static(name),
                    HeaderValue::from_static(value),
                )
            })
            .collect()
    }

    #[test]
    fn muse_agent_roles_map_to_request_kinds() {
        // The prompt imitates another harness: Muse is classified from headers only.
        let body = json!({"instructions": "You are Codex, a coding agent", "input": "hi"});
        for (role, parent, kind, source) in [
            (Some("main"), None, "main", Some("kind_header")),
            (
                Some("reminder:goal-reminder"),
                None,
                "side",
                Some("kind_header"),
            ),
            (
                Some("reminder:goal-reminder"),
                Some("parent"),
                "side",
                Some("kind_header"),
            ),
            (
                Some("explorer"),
                Some("parent"),
                "subagent",
                Some("parent_thread_header"),
            ),
            (
                None,
                Some("parent"),
                "subagent",
                Some("parent_thread_header"),
            ),
            (Some("explorer"), None, "unknown", None),
            (None, None, "unknown", None),
        ] {
            let mut headers = headers(&[("x-client-id", "tbh:exec"), ("user-agent", MUSE_AGENT)]);
            for (name, value) in [
                ("x-tbh-agent-role", role),
                ("x-tbh-parent-thread-id", parent),
            ] {
                if let Some(value) = value {
                    headers.insert(name, HeaderValue::from_static(value));
                }
            }
            let (policy, observed) = classify_and_observe_harness(
                Some(&body),
                Some("root"),
                None,
                false,
                None,
                false,
                None,
                &headers,
            );
            let case = format!("{role:?} / {parent:?}");
            assert_eq!(policy, Some(kind), "{case}");
            assert_eq!(observed.harness, Some("muse_code"), "{case}");
            assert_eq!(observed.version.as_deref(), Some("1.5.1"), "{case}");
            assert_eq!(observed.kind, source.is_some().then_some(kind), "{case}");
            assert_eq!(observed.kind_source, source, "{case}");
        }
    }

    #[test]
    fn only_headers_can_contradict_muse_code() {
        let classify = |body: &serde_json::Value, headers: &HeaderMap| {
            classify_and_observe_harness(
                Some(body),
                Some("root"),
                None,
                false,
                None,
                false,
                None,
                headers,
            )
        };
        let mut headers = headers(&[
            ("x-client-id", "tbh:exec"),
            ("user-agent", MUSE_AGENT),
            ("x-tbh-agent-role", "main"),
        ]);
        let plain = json!({"input": "hi"});
        let expected = classify(&plain, &headers);
        assert_eq!(expected.1.harness, Some("muse_code"));
        for body in [
            json!({"input": "hi", "client_metadata": {"originator": "codex_cli_rs"}}),
            json!({"input": "hi", "tags": ["product=hermes-agent"]}),
        ] {
            assert_eq!(classify(&body, &headers), expected, "{body}");
        }

        headers.insert("originator", HeaderValue::from_static("codex_cli_rs"));
        assert_eq!(classify(&plain, &headers).1.detection, "ambiguous");
    }

    #[test]
    fn muse_headers_do_not_change_other_clients() {
        let body = json!({"system": "You are omp's trusted coding assistant."});
        for identity in [
            &[("user-agent", "claude-cli/1.2.3")][..],
            &[("user-agent", "codex_cli_rs/1.2.3")],
            &[("user-agent", "curl/8")],
            &[("user-agent", "curl/8"), ("x-client-id", "tbh:exec")],
            &[("user-agent", MUSE_AGENT)],
            &[("user-agent", MUSE_AGENT), ("x-client-id", "other")],
        ] {
            let plain = headers(identity);
            let mut tagged = plain.clone();
            tagged.extend(headers(&[
                ("x-tbh-agent-role", "reminder:goal-reminder"),
                ("x-tbh-parent-thread-id", "parent"),
            ]));
            for body in [None, Some(&body)] {
                let classify = |headers| {
                    classify_and_observe_harness(
                        body,
                        Some("root"),
                        None,
                        false,
                        None,
                        false,
                        None,
                        headers,
                    )
                };
                let result = classify(&tagged);
                assert_eq!(result, classify(&plain), "{identity:?}");
                assert_ne!(result.1.harness, Some("muse_code"), "{identity:?}");
            }
        }
    }
}
