use http::HeaderMap;
use serde_json::Value;

use super::{
    ClientRequestKind, OMP_BILLING_ENTRYPOINT, RequestView, aside, classify_explicit_request_class,
    classify_legacy, claude_code, codex, hermes, muse, omp, opencode, senpi,
};

/// Product and request-kind evidence, independent of the legacy policy classification.
#[derive(Debug, PartialEq, Eq)]
pub struct HarnessObservation {
    pub harness: Option<&'static str>,
    pub detection: &'static str,
    pub source: Option<&'static str>,
    pub kind: Option<&'static str>,
    pub kind_source: Option<&'static str>,
    pub version: Option<String>,
}

#[cfg(test)]
fn observe_harness(
    value: Option<&Value>,
    session_id: Option<&str>,
    parent_session_id: Option<&str>,
    headers: &HeaderMap,
) -> HarnessObservation {
    let view = value.map(|value| RequestView::new(value, session_id, parent_session_id));
    observe(view.as_ref(), headers, false)
}

/// Return the policy classification and a separate harness observation.
/// Both results share the request view and its lazily evaluated family markers.
/// Muse Code is classified from its headers alone, so both results agree.
#[allow(clippy::too_many_arguments)]
pub fn classify_and_observe_harness(
    value: Option<&Value>,
    session_id: Option<&str>,
    parent_session_id: Option<&str>,
    has_claude_agent: bool,
    claude_request_class: Option<&str>,
    is_compact_endpoint: bool,
    codex_signals: Option<&codex::CodexRequestSignals<'_>>,
    headers: &HeaderMap,
) -> (Option<&'static str>, HarnessObservation) {
    let view = value.map(|value| RequestView::new(value, session_id, parent_session_id));
    let view = view.as_ref();
    let observation = observe(view, headers, is_compact_endpoint);
    if observation.harness == Some(Harness::MuseCode.name()) {
        let kind = observation
            .kind
            .or_else(|| view.map(|_| ClientRequestKind::Unknown.as_str()));
        return (kind, observation);
    }
    let legacy = classify_legacy(
        || view,
        has_claude_agent,
        claude_request_class,
        is_compact_endpoint,
        codex_signals,
    );
    (legacy, observation)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Harness {
    ClaudeCode,
    Codex,
    Omp,
    OpenCode,
    Hermes,
    Aside,
    Senpi,
    MuseCode,
}

impl Harness {
    const ALL: [Self; 8] = [
        Self::ClaudeCode,
        Self::Codex,
        Self::Omp,
        Self::OpenCode,
        Self::Hermes,
        Self::Aside,
        Self::Senpi,
        Self::MuseCode,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Codex => "codex",
            Self::Omp => "omp",
            Self::OpenCode => "opencode",
            Self::Hermes => "hermes",
            Self::Aside => "aside",
            Self::Senpi => "senpi",
            Self::MuseCode => "muse_code",
        }
    }

    fn signature(self, view: &RequestView<'_>, headers: &HeaderMap) -> Option<&'static str> {
        let system = match self {
            Self::ClaudeCode => claude_code::has_signature(view),
            Self::Codex => codex::has_signature(view),
            Self::Omp => omp::main_kind(view).is_some() || omp::classify_advisor(view).is_some(),
            Self::OpenCode => opencode::has_signature(view),
            Self::Hermes => hermes::has_signature(view),
            Self::Aside => aside::has_signature(view),
            Self::Senpi => senpi::has_signature(view),
            // Identified by headers only.
            Self::MuseCode => false,
        };
        if system {
            return Some("request_signature");
        }
        let entrypoint = view.billing().and_then(|billing| billing.entrypoint);
        match self {
            Self::ClaudeCode if matches!(entrypoint, Some("cli" | "sdk-cli")) => {
                Some("billing_entrypoint")
            }
            Self::Omp if entrypoint == Some(OMP_BILLING_ENTRYPOINT) => Some("billing_entrypoint"),
            Self::Codex if codex_metadata_signature(view, headers) => Some("client_metadata"),
            _ => None,
        }
    }

    fn marker_kind(self, view: &RequestView<'_>) -> Option<ClientRequestKind> {
        match self {
            Self::ClaudeCode => claude_code::main_or_subagent_kind(view, false),
            Self::Codex => codex::has_signature(view).then_some(ClientRequestKind::Main),
            Self::Omp => omp::classify_advisor(view)
                .or_else(|| omp::auxiliary_kind(view))
                .or_else(|| omp::main_kind(view)),
            Self::OpenCode => opencode::auxiliary_kind(view).or_else(|| opencode::main_kind(view)),
            Self::Hermes => hermes::auxiliary_kind(view).or_else(|| hermes::main_kind(view)),
            Self::Aside => aside::auxiliary_kind(view).or_else(|| aside::classify_main(view)),
            Self::Senpi => senpi::auxiliary_kind(view).or_else(|| senpi::classify_main(view)),
            Self::MuseCode => None,
        }
        .filter(|kind| *kind != ClientRequestKind::Unknown)
    }
}

fn observe(
    view: Option<&RequestView<'_>>,
    headers: &HeaderMap,
    is_compact_endpoint: bool,
) -> HarnessObservation {
    let explicit = explicit_products(view, headers);
    let mut signatures = Evidence::default();
    if let Some(view) = view {
        for harness in Harness::ALL {
            if let Some(source) = harness.signature(view, headers) {
                signatures.add(harness, source, None);
            }
        }
    }
    let evidence = if matches!(explicit, Evidence::None) {
        signatures
    } else {
        explicit
    };
    let (harness, detection, source, version) = match evidence {
        Evidence::None => (None, "unknown", None, None),
        Evidence::Ambiguous => (None, "ambiguous", None, None),
        Evidence::Unique {
            harness,
            source,
            version,
        } => (Some(harness), "identified", Some(source), version),
    };
    let kind =
        harness.and_then(|harness| observe_kind(harness, view, headers, is_compact_endpoint));
    HarnessObservation {
        harness: harness.map(Harness::name),
        detection,
        source,
        kind: kind.map(|(kind, _)| kind.as_str()),
        kind_source: kind.map(|(_, source)| source),
        version: version.flatten().map(str::to_owned),
    }
}

fn observe_kind(
    harness: Harness,
    view: Option<&RequestView<'_>>,
    headers: &HeaderMap,
    is_compact_endpoint: bool,
) -> Option<(ClientRequestKind, &'static str)> {
    if harness == Harness::ClaudeCode {
        if let Some(kind) = header(headers, "x-claude-code-request-class")
            .and_then(classify_explicit_request_class)
            .flatten()
        {
            return Some((kind, "request_class"));
        }
        if header(headers, "x-claude-code-agent-id").is_some() {
            return Some((ClientRequestKind::Subagent, "agent_header"));
        }
    }
    if is_compact_endpoint {
        return Some((ClientRequestKind::Compaction, "endpoint"));
    }
    if harness == Harness::MuseCode {
        return muse::header_kind(headers);
    }
    if harness == Harness::ClaudeCode
        && let Some(view) = view
    {
        if let Some(kind) = claude_code::auxiliary_kind(view) {
            return Some((kind, "request_signature"));
        }
        if view.billing().is_some_and(|billing| {
            billing.is_subagent && matches!(billing.entrypoint, Some("cli" | "sdk-cli"))
        }) {
            return Some((ClientRequestKind::Subagent, "billing_attribution"));
        }
    }
    if harness == Harness::Codex {
        let signals = codex::CodexRequestSignals {
            subagent_header: header(headers, "x-openai-subagent"),
            guardian_header: header(headers, "x-codex-guardian").is_some(),
            ..Default::default()
        };
        if let Some(kind) = codex::header_kind(&signals) {
            return Some((kind, "kind_header"));
        }
        let body_subagent = view.and_then(|view| codex_metadata_field(view, "x-openai-subagent"));
        if let Some(kind) = body_subagent.and_then(codex::classify_subagent_header) {
            return Some((kind, "client_metadata"));
        }
        if let Some(kind) = view.and_then(codex::body_kind) {
            return Some((kind, "request_signature"));
        }
        if header(headers, "x-codex-parent-thread-id").is_some() {
            return Some((ClientRequestKind::Subagent, "parent_thread_header"));
        }
    }
    view.and_then(|view| harness.marker_kind(view))
        .map(|kind| (kind, "request_signature"))
}

fn header<'a>(headers: &'a HeaderMap, key: &'static str) -> Option<&'a str> {
    headers
        .get(key)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn codex_metadata_signature(view: &RequestView<'_>, headers: &HeaderMap) -> bool {
    // The named envelope corroborates Codex's flat Responses metadata without
    // reparsing IDs or assigning meaning to arbitrary metadata keys.
    const TURN_METADATA: &str = "x-codex-turn-metadata";
    header(headers, TURN_METADATA)
        .or_else(|| codex_metadata_field(view, TURN_METADATA))
        .is_some_and(|value| value.len() <= 8_096)
        && codex_metadata_field(view, "x-codex-window-id").is_some()
        && (codex_metadata_field(view, "session_id").is_some()
            || codex_metadata_field(view, "thread_id").is_some())
}

fn codex_metadata_field<'a>(view: &RequestView<'a>, key: &str) -> Option<&'a str> {
    view.value()
        .get("client_metadata")?
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

#[derive(Default)]
enum Evidence<'a> {
    #[default]
    None,
    Unique {
        harness: Harness,
        source: &'static str,
        // Outer None: no version was asserted. Some(None): versions conflict.
        version: Option<Option<&'a str>>,
    },
    Ambiguous,
}

impl<'a> Evidence<'a> {
    fn add(&mut self, harness: Harness, source: &'static str, version: Option<&'a str>) {
        match self {
            Self::None => {
                *self = Self::Unique {
                    harness,
                    source,
                    version: version.map(Some),
                };
            }
            Self::Unique {
                harness: existing,
                version: current,
                ..
            } if *existing == harness => {
                if let Some(version) = version {
                    match *current {
                        None => *current = Some(Some(version)),
                        Some(Some(other)) if other != version => *current = Some(None),
                        _ => {}
                    }
                }
            }
            Self::Unique { .. } => *self = Self::Ambiguous,
            Self::Ambiguous => {}
        }
    }
}

fn explicit_products<'a>(view: Option<&RequestView<'_>>, headers: &'a HeaderMap) -> Evidence<'a> {
    let mut evidence = Evidence::default();
    let is_muse = muse::is_muse_code_client(headers);
    // Only another header can contradict the Muse Code headers.
    let view = view.filter(|_| !is_muse);
    if is_muse {
        let version = headers
            .get(http::header::USER_AGENT)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_ascii_whitespace().next())
            .and_then(|product| product.split_once('/'))
            .and_then(|(_, version)| verified_version(version));
        evidence.add(Harness::MuseCode, "user_agent", version);
    }
    for value in headers.get_all(http::header::USER_AGENT) {
        let Some(product) = value
            .to_str()
            .ok()
            .and_then(|value| value.split_ascii_whitespace().next())
        else {
            continue;
        };
        let Some((name, version)) = product.split_once('/') else {
            continue;
        };
        if let Some(harness) = user_agent_product(name) {
            evidence.add(harness, "user_agent", verified_version(version));
        }
    }
    for value in headers.get_all("originator") {
        if value
            .to_str()
            .is_ok_and(|value| is_codex_product(value.trim()))
        {
            evidence.add(Harness::Codex, "originator", None);
        }
    }
    if view
        .and_then(|view| codex_metadata_field(view, "originator"))
        .is_some_and(is_codex_product)
    {
        evidence.add(Harness::Codex, "client_metadata", None);
    }
    if view
        .and_then(|view| view.value().get("tags"))
        .and_then(Value::as_array)
        .is_some_and(|tags| {
            tags.iter()
                .any(|tag| tag.as_str() == Some("product=hermes-agent"))
        })
    {
        evidence.add(Harness::Hermes, "product_tag", None);
    }
    // Claude session headers are also emitted by OMP. Generic affinity
    // headers and arbitrary session-id substrings convey no product identity.
    for (key, harness) in [
        ("x-hermes-session-id", Harness::Hermes),
        ("x-aside-provider-session-id", Harness::Aside),
        ("x-aside-session-id", Harness::Aside),
    ] {
        if header(headers, key).is_some_and(|id| id.len() <= 512) {
            evidence.add(harness, key, None);
        }
    }
    evidence
}

fn is_codex_product(value: &str) -> bool {
    [
        "codex_cli_rs",
        "codex-tui",
        "codex_vscode",
        "codex_exec",
        "codex_sdk",
    ]
    .into_iter()
    .any(|product| value.eq_ignore_ascii_case(product))
}

fn user_agent_product(name: &str) -> Option<Harness> {
    if is_codex_product(name) {
        return Some(Harness::Codex);
    }
    [
        ("claude-cli", Harness::ClaudeCode),
        ("omp", Harness::Omp),
        ("oh-my-pi", Harness::Omp),
        ("opencode", Harness::OpenCode),
        ("hermes-agent", Harness::Hermes),
        ("aside", Harness::Aside),
        ("senpi", Harness::Senpi),
    ]
    .into_iter()
    .find_map(|(product, harness)| name.eq_ignore_ascii_case(product).then_some(harness))
}

// Accept the numeric release component only when the wire product supplies it explicitly.
fn verified_version(raw: &str) -> Option<&str> {
    if raw.len() > 32 {
        return None;
    }
    let mut parts = raw.split('.');
    let valid_part =
        |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    (parts
        .by_ref()
        .take(3)
        .filter(|part| valid_part(part))
        .count()
        == 3
        && parts.next().is_none())
    .then_some(raw)
}

#[cfg(test)]
mod tests {
    use http::HeaderValue;
    use serde_json::json;

    use super::*;
    use crate::request_classification::classify_client_request_kind_with_endpoint_and_signals;

    #[test]
    fn identifies_all_seven_from_sessionless_product_signatures() {
        let cases = [
            (
                "You are an agent for Claude Code, Anthropic's official CLI for Claude.",
                "claude_code",
                "subagent",
            ),
            ("You are Codex, a coding agent", "codex", "main"),
            ("You are omp's trusted coding assistant.", "omp", "main"),
            (
                "You are an AI agent running in OpenCode",
                "opencode",
                "main",
            ),
            (
                "You are Hermes Agent, built by Nous Research.",
                "hermes",
                "main",
            ),
            (
                "You are Aside, a helpful, proactive, and smart AI browser.",
                "aside",
                "main",
            ),
            ("You are senpi, a coding assistant", "senpi", "main"),
        ];
        for (system, harness, kind) in cases {
            let body = json!({"system": system});
            let result = observe_harness(Some(&body), None, None, &HeaderMap::new());
            assert_eq!(result.harness, Some(harness));
            assert_eq!(result.detection, "identified");
            assert_eq!(result.kind, Some(kind));
            assert_eq!(result.version, None);
        }
    }

    #[test]
    fn exact_hermes_product_without_session_or_body_identifies_without_guessing_kind() {
        let mut headers = HeaderMap::new();
        headers.insert("user-agent", HeaderValue::from_static("hermes-agent/1.2.3"));
        let result = observe_harness(None, None, None, &headers);
        assert_eq!(result.harness, Some("hermes"));
        assert_eq!(result.source, Some("user_agent"));
        assert_eq!(result.kind, None);
        assert_eq!(result.kind_source, None);
    }

    #[test]
    fn exact_hermes_product_tag_beats_another_harness_signature() {
        let body = json!({
            "tags": ["product=hermes-agent"],
            "system": "You are an AI agent running in OpenCode",
        });
        let result = observe_harness(Some(&body), None, None, &HeaderMap::new());
        assert_eq!(result.harness, Some("hermes"));
        assert_eq!(result.source, Some("product_tag"));
        assert_eq!(result.kind, None);
        assert_eq!(result.version, None);
    }

    #[test]
    fn dedicated_session_headers_preserve_conflicting_evidence() {
        let mut headers = HeaderMap::new();
        headers.insert("x-hermes-session-id", HeaderValue::from_static("a"));
        assert_eq!(
            observe_harness(None, None, None, &headers).harness,
            Some("hermes")
        );
        headers.insert("x-aside-session-id", HeaderValue::from_static("b"));
        let observation = observe_harness(None, None, None, &headers);
        assert_eq!(observation.detection, "ambiguous");
        assert_eq!(observation.harness, None);
    }

    #[test]
    fn weak_and_shared_evidence_never_identifies_a_harness() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "user-agent",
            HeaderValue::from_static("example-codex/1.2.3"),
        );
        headers.insert(
            "x-claude-code-session-id",
            HeaderValue::from_static("shared"),
        );
        headers.insert(
            "x-codex-turn-metadata",
            HeaderValue::from_static(r#"{"session_id":"a"}"#),
        );
        headers.insert(
            "x-opencode-session-id",
            HeaderValue::from_static("also-shared"),
        );
        let body = json!({
            "system": "You are a helpful AI assistant tasked with summarizing conversations.",
            "client_metadata": {"session_id": "client-session"},
            "tags": ["product=hermes-agent-impersonator"],
            "messages": [{"role": "user", "content": "Complete assignment thoroughly:"}],
        });
        for (session, parent) in [
            (None, None),
            (Some("aside:worker:parent:worker"), Some("parent")),
            (Some("user:btw:branch"), Some("user")),
            (Some("user:side:branch"), Some("user")),
        ] {
            let result = observe_harness(Some(&body), session, parent, &headers);
            assert_eq!(result.detection, "unknown");
            assert_eq!(result.harness, None);
            assert_eq!(result.kind, None);
            assert_eq!(result.version, None);
        }
    }

    #[test]
    fn conflicting_signatures_tie_but_an_explicit_product_wins() {
        let body = json!({
            "system": "You are Hermes Agent, built by Nous Research.",
            "messages": [{"role": "system", "content": "You are an AI agent running in OpenCode"}],
        });
        let mut headers = HeaderMap::new();
        let ambiguous = observe_harness(Some(&body), None, None, &headers);
        assert_eq!(ambiguous.detection, "ambiguous");
        assert_eq!(ambiguous.harness, None);
        assert_eq!(ambiguous.kind, None);

        headers.insert("user-agent", HeaderValue::from_static("opencode/1.2.3"));
        let identified = observe_harness(Some(&body), None, None, &headers);
        assert_eq!(identified.harness, Some("opencode"));
        assert_eq!(identified.version.as_deref(), Some("1.2.3"));
        assert_eq!(identified.kind, Some("main"));

        headers.insert("originator", HeaderValue::from_static("codex_cli_rs"));
        let tied = observe_harness(Some(&body), None, None, &headers);
        assert_eq!(tied.detection, "ambiguous");
        assert_eq!(tied.version, None);
        assert_eq!(tied.kind, None);
    }

    #[test]
    fn recognized_product_does_not_copy_unverified_or_conflicting_versions() {
        let mut headers = HeaderMap::new();
        headers.append(
            "user-agent",
            HeaderValue::from_static("claude-cli/not-a-version"),
        );
        let result = observe_harness(None, None, None, &headers);
        assert_eq!(result.harness, Some("claude_code"));
        assert_eq!(result.version, None);
        assert_eq!(result.kind, None);

        headers.append("user-agent", HeaderValue::from_static("claude-cli/1.2.3"));
        headers.append("user-agent", HeaderValue::from_static("claude-cli/1.2.4"));
        let result = observe_harness(None, None, None, &headers);
        assert_eq!(result.harness, Some("claude_code"));
        assert_eq!(result.version, None);
    }

    #[test]
    fn codex_observation_combines_structured_metadata_with_a_distinct_signal() {
        let body = json!({
            "client_metadata": {"session_id": "id", "x-codex-window-id": "window"},
            "generate": false,
        });
        let mut headers = HeaderMap::new();
        let envelope = json!({"session_id": "id", "extra": "x".repeat(8_000)}).to_string();
        headers.insert(
            "x-codex-turn-metadata",
            HeaderValue::from_str(&envelope).unwrap_or_else(|err| panic!("test envelope: {err}")),
        );
        let result = observe_harness(Some(&body), None, None, &headers);
        assert_eq!(result.harness, Some("codex"));
        assert_eq!(result.source, Some("client_metadata"));
        assert_eq!(result.kind, Some("prewarm"));
        assert_eq!(result.kind_source, Some("request_signature"));
    }

    #[test]
    fn codex_body_originator_is_explicit_product_evidence() {
        let body = json!({
            "client_metadata": {"originator": "codex_cli_rs"},
            "system": "You are an AI agent running in OpenCode",
        });
        let result = observe_harness(Some(&body), None, None, &HeaderMap::new());
        assert_eq!(result.harness, Some("codex"));
        assert_eq!(result.kind, None);
    }

    #[test]
    fn request_class_is_kind_evidence_only_for_identified_claude_code() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-claude-code-request-class",
            HeaderValue::from_static("review"),
        );
        let anonymous = observe_harness(None, None, None, &headers);
        assert_eq!(anonymous.detection, "unknown");
        assert_eq!(anonymous.kind, None);
        assert_eq!(anonymous.kind_source, None);

        headers.insert("user-agent", HeaderValue::from_static("claude-cli/1.2.3"));
        let observed = observe_harness(None, None, None, &headers);
        assert_eq!(observed.harness, Some("claude_code"));
        assert_eq!(observed.kind, Some("review"));
        assert_eq!(observed.kind_source, Some("request_class"));
    }

    #[test]
    fn combined_classification_preserves_policy_precedence() {
        let body = json!({
            "system": "You are omp's trusted coding assistant.",
            "messages": [{"role": "user", "content": "Complete assignment thoroughly:"}],
        });
        let headers = HeaderMap::new();
        for (session, explicit_class, compact, expected) in [
            (None, None, false, None),
            (Some("session"), None, false, Some("subagent")),
            (Some("session"), Some("main"), true, Some("main")),
            (Some("session"), None, true, Some("compaction")),
        ] {
            let (legacy, observed) = classify_and_observe_harness(
                Some(&body),
                session,
                None,
                false,
                explicit_class,
                compact,
                None,
                &headers,
            );
            assert_eq!(legacy, expected);
            assert_eq!(
                legacy,
                classify_client_request_kind_with_endpoint_and_signals(
                    Some(&body),
                    session,
                    None,
                    false,
                    explicit_class,
                    compact,
                    None,
                )
            );
            assert_eq!(observed.harness, Some("omp"));
            assert_eq!(
                observed.kind,
                Some(if compact { "compaction" } else { "subagent" })
            );
        }
    }

    #[test]
    fn classifies_omp_and_senpi_subagent_markers_only_when_present() {
        let omp = "You are omp's trusted coding assistant.";
        let senpi = "You are senpi, a coding agent.";
        let headers = HeaderMap::new();
        for (harness, main_system, subagent_system, subagent_user) in [
            (
                "omp",
                omp,
                omp,
                "Complete the assignment below, thoroughly:\nReview the change",
            ),
            (
                "omp",
                omp,
                omp,
                "Complete assignment thoroughly:\nReview the change",
            ),
            ("senpi", senpi, senpi, "Task: Review the change"),
            (
                "senpi",
                senpi,
                senpi,
                "Extract durable facts from this payload and record each accepted fact with record_fact.",
            ),
            (
                "senpi",
                senpi,
                "You are running as an omo senpi-task child reviewer.",
                "Review the change",
            ),
        ] {
            for (system, user, expected) in [
                (subagent_system, subagent_user, "subagent"),
                (main_system, "What should I work on next?", "main"),
            ] {
                let body = json!({
                    "system": system,
                    "messages": [{"role": "user", "content": user}],
                });
                let (legacy, observed) = classify_and_observe_harness(
                    Some(&body),
                    Some("session"),
                    None,
                    false,
                    None,
                    false,
                    None,
                    &headers,
                );
                assert_eq!(legacy, Some(expected), "{harness}: {system} / {user}");
                assert_eq!(observed.harness, Some(harness));
                assert_eq!(
                    observed.kind,
                    Some(expected),
                    "{harness}: {system} / {user}"
                );
            }
        }
    }

    #[test]
    fn legacy_raw_id_classification_does_not_become_observed_kind() {
        let mut headers = HeaderMap::new();
        headers.insert("user-agent", HeaderValue::from_static("aside/1.2.3"));
        let body = json!({});
        let (legacy, observed) = classify_and_observe_harness(
            Some(&body),
            Some("aside:worker:parent:worker"),
            None,
            false,
            None,
            false,
            None,
            &headers,
        );
        assert_eq!(legacy, Some("subagent"));
        assert_eq!(observed.harness, Some("aside"));
        assert_eq!(observed.kind, None);
    }
}
