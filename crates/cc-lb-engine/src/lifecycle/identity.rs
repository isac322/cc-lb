use sha2::{Digest, Sha256};

use super::*;

use cc_lb_storage_api::{DEFAULT_THREAD_STICKY_SUBAGENT_TTL_SECS, ThreadStickySubagentStore};

mod observation;

pub(super) const THREAD_STICKY_SUBAGENT_SHARD_COUNT: usize = 16;
pub(super) const MAX_THREAD_STICKY_SUBAGENTS_PER_SHARD: usize = 512;
const NEGATIVE_LATCH_TTL_SECS: u64 = 60;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ThreadStickySubagentKey {
    pub(super) principal_id: String,
    pub(super) observed_session_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StickyLatchState {
    Latched,
    NotLatched,
}

#[derive(Clone, Copy, Debug)]
struct StickyLatchEntry {
    state: StickyLatchState,
    expires_at_unix_secs: u64,
    sequence: u64,
}

#[derive(Clone)]
pub struct ThreadStickySubagentLatch {
    pub(super) next_sequence: Arc<AtomicU64>,
    pub(super) seed_epoch: Arc<AtomicU64>,
    shards: Arc<
        [Mutex<HashMap<ThreadStickySubagentKey, StickyLatchEntry>>;
            THREAD_STICKY_SUBAGENT_SHARD_COUNT],
    >,
}

impl ThreadStickySubagentLatch {
    pub fn new() -> Self {
        Self {
            next_sequence: Arc::new(AtomicU64::new(0)),
            seed_epoch: Arc::new(AtomicU64::new(0)),
            shards: Arc::new(std::array::from_fn(|_| Mutex::new(HashMap::new()))),
        }
    }

    pub(super) fn shard_index(key: &ThreadStickySubagentKey) -> usize {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        (hasher.finish() as usize) % THREAD_STICKY_SUBAGENT_SHARD_COUNT
    }

    pub fn seed_local(
        &self,
        principal_id: &str,
        observed_session_id: &str,
        expires_at_unix_secs: u64,
    ) {
        self.seed_epoch.fetch_add(1, Ordering::AcqRel);
        let key = ThreadStickySubagentKey {
            principal_id: principal_id.to_owned(),
            observed_session_id: observed_session_id.to_owned(),
        };
        let shard = &self.shards[Self::shard_index(&key)];
        let mut shard = shard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let next_expires = match shard.get(&key) {
            Some(existing) if existing.state == StickyLatchState::Latched => {
                existing.expires_at_unix_secs.max(expires_at_unix_secs)
            }
            _ => expires_at_unix_secs,
        };
        if !shard.contains_key(&key) && shard.len() >= MAX_THREAD_STICKY_SUBAGENTS_PER_SHARD {
            evict_oldest(&mut shard);
        }
        shard.insert(
            key,
            StickyLatchEntry {
                state: StickyLatchState::Latched,
                expires_at_unix_secs: next_expires,
                sequence,
            },
        );
    }

    pub fn invalidate_local(&self, principal_id: &str, observed_session_id: &str) {
        self.seed_epoch.fetch_add(1, Ordering::AcqRel);
        let key = ThreadStickySubagentKey {
            principal_id: principal_id.to_owned(),
            observed_session_id: observed_session_id.to_owned(),
        };
        let shard = &self.shards[Self::shard_index(&key)];
        let mut shard = shard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shard.remove(&key);
    }

    pub fn clear_negative_entries(&self) {
        self.seed_epoch.fetch_add(1, Ordering::AcqRel);
        for shard in self.shards.iter() {
            let mut shard = shard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            shard.retain(|_, entry| entry.state == StickyLatchState::Latched);
        }
    }

    pub(super) fn seed_epoch(&self) -> u64 {
        self.seed_epoch.load(Ordering::Acquire)
    }

    pub(super) fn check_local(
        &self,
        key: &ThreadStickySubagentKey,
        now_unix_secs: u64,
    ) -> Option<bool> {
        let shard = &self.shards[Self::shard_index(key)];
        let mut shard = shard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match shard.get(key).copied() {
            Some(entry) if entry.expires_at_unix_secs > now_unix_secs => {
                Some(entry.state == StickyLatchState::Latched)
            }
            Some(_) => {
                shard.remove(key);
                None
            }
            None => None,
        }
    }

    pub(super) fn record_negative_local(
        &self,
        key: ThreadStickySubagentKey,
        expires_at_unix_secs: u64,
        now_unix_secs: u64,
    ) {
        let shard = &self.shards[Self::shard_index(&key)];
        let mut shard = shard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = shard.get(&key)
            && existing.state == StickyLatchState::Latched
            && existing.expires_at_unix_secs > now_unix_secs
        {
            return;
        }
        let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed) + 1;
        if !shard.contains_key(&key) && shard.len() >= MAX_THREAD_STICKY_SUBAGENTS_PER_SHARD {
            evict_oldest(&mut shard);
        }
        shard.insert(
            key,
            StickyLatchEntry {
                state: StickyLatchState::NotLatched,
                expires_at_unix_secs,
                sequence,
            },
        );
    }

    #[cfg(test)]
    pub(super) fn observe(&self, key: ThreadStickySubagentKey, seed: bool) -> bool {
        let shard = &self.shards[Self::shard_index(&key)];
        let mut shard = shard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seed {
            self.seed_epoch.fetch_add(1, Ordering::AcqRel);
            let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed) + 1;
            if !shard.contains_key(&key) && shard.len() >= MAX_THREAD_STICKY_SUBAGENTS_PER_SHARD {
                evict_oldest(&mut shard);
            }
            shard.insert(
                key,
                StickyLatchEntry {
                    state: StickyLatchState::Latched,
                    expires_at_unix_secs: u64::MAX,
                    sequence,
                },
            );
            true
        } else {
            shard
                .get(&key)
                .is_some_and(|entry| entry.state == StickyLatchState::Latched)
        }
    }
}

fn evict_oldest(shard: &mut HashMap<ThreadStickySubagentKey, StickyLatchEntry>) {
    if let Some(oldest_key) = shard
        .iter()
        .min_by_key(|(_, entry)| entry.sequence)
        .map(|(key, _)| key.clone())
    {
        shard.remove(&oldest_key);
    }
}

impl Default for ThreadStickySubagentLatch {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
pub(super) fn apply_thread_sticky_subagent_latch(
    latch: &ThreadStickySubagentLatch,
    principal_id: &str,
    value: Option<&Value>,
    metadata: &mut RequestCacheMetadata,
) {
    if metadata.claude_agent_id.is_some() || metadata.explicit_request_class.is_some() {
        return;
    }
    let Some(observed_session_id) = metadata
        .observed_session_id
        .as_deref()
        .or(metadata.thread_id.as_deref())
    else {
        return;
    };
    let key = ThreadStickySubagentKey {
        principal_id: principal_id.to_owned(),
        observed_session_id: observed_session_id.to_owned(),
    };
    if metadata.request_kind.as_deref() == Some("subagent")
        && value.is_some_and(|value| {
            is_thread_sticky_subagent_seed(
                value,
                Some(observed_session_id),
                metadata.parent_session_id.as_deref(),
            )
        })
    {
        latch.observe(key, true);
    } else if matches!(metadata.request_kind.as_deref(), Some("main" | "unknown"))
        && latch.observe(key, false)
    {
        metadata.request_kind = Some("subagent".to_owned());
    }
}

pub(super) async fn apply_thread_sticky_subagent_latch_async(
    latch: &ThreadStickySubagentLatch,
    store: Option<&dyn ThreadStickySubagentStore>,
    clock: &dyn cc_lb_clock::Clock,
    principal_id: &str,
    metadata: &mut RequestCacheMetadata,
) {
    if metadata.claude_agent_id.is_some() || metadata.explicit_request_class.is_some() {
        return;
    }
    let Some(observed_session_id) = metadata
        .observed_session_id
        .as_deref()
        .or(metadata.thread_id.as_deref())
    else {
        return;
    };
    let seed = match metadata.request_kind.as_deref() {
        Some("subagent") if metadata.sticky_seed => true,
        Some("main" | "unknown") => false,
        _ => return,
    };
    if resolve_subagent_scope(
        latch,
        store,
        principal_id,
        observed_session_id,
        unix_secs(clock.now()),
        seed,
    )
    .await
        && !seed
    {
        metadata.request_kind = Some("subagent".to_owned());
        if let Some(identity) = metadata.harness_identity.as_deref_mut() {
            identity.kind = Some("subagent".to_owned());
            identity.kind_source = Some("session_history".to_owned());
        }
    }
}

// Only the proxy's original decision can read or seed cluster-wide history.
// Observational matches must never change the session fenced before dispatch.
async fn resolve_subagent_scope(
    latch: &ThreadStickySubagentLatch,
    store: Option<&dyn ThreadStickySubagentStore>,
    principal_id: &str,
    observed_session_id: &str,
    now_unix_secs: u64,
    seed: bool,
) -> bool {
    if seed {
        latch.seed_local(
            principal_id,
            observed_session_id,
            now_unix_secs.saturating_add(DEFAULT_THREAD_STICKY_SUBAGENT_TTL_SECS),
        );
        if let Some(store) = store
            && let Err(error) = store
                .seed_thread_sticky_subagent(
                    principal_id,
                    observed_session_id,
                    now_unix_secs,
                    DEFAULT_THREAD_STICKY_SUBAGENT_TTL_SECS,
                )
                .await
        {
            tracing::warn!(
                %error,
                principal_id,
                observed_session_id,
                "failed to persist thread sticky subagent seed"
            );
        }
        return true;
    }
    let key = ThreadStickySubagentKey {
        principal_id: principal_id.to_owned(),
        observed_session_id: observed_session_id.to_owned(),
    };
    if let Some(known) = latch.check_local(&key, now_unix_secs) {
        return known;
    }
    let Some(store) = store else {
        return false;
    };
    let seed_epoch = latch.seed_epoch();
    match store
        .is_thread_sticky_subagent(principal_id, observed_session_id, now_unix_secs)
        .await
    {
        Ok(Some(expires_at_unix_secs)) => {
            latch.seed_local(principal_id, observed_session_id, expires_at_unix_secs);
            true
        }
        Ok(None) => {
            if latch.seed_epoch() == seed_epoch {
                latch.record_negative_local(
                    key,
                    now_unix_secs.saturating_add(NEGATIVE_LATCH_TTL_SECS),
                    now_unix_secs,
                );
            }
            false
        }
        Err(error) => {
            tracing::warn!(
                %error,
                principal_id,
                observed_session_id,
                "failed to query thread sticky subagent store"
            );
            false
        }
    }
}
pub(super) const HERMES_PRODUCT_TAG: &str = "product=hermes-agent";
pub(super) const HERMES_CONVERSATION_TAG_PREFIX: &str = "conversation=";
pub(crate) const MAX_IDENTITY_VALUE_BYTES: usize = 512;

#[derive(Default)]
pub(crate) struct MetadataIdentity {
    codex_turn: Option<Value>,
    pub(crate) session_id: Option<String>,
    pub(crate) parent_session_id: Option<String>,
}

#[derive(Default)]
pub(super) struct RequestIdentityMetadata {
    pub(super) harness_identity: Option<Box<cc_lb_request_log::HarnessIdentity>>,
    pub(super) sticky_seed: bool,
    pub(super) thread_id: Option<String>,
    pub(super) observed_session_id: Option<String>,
    pub(super) request_kind: Option<String>,
    pub(super) explicit_request_class: Option<String>,
    pub(super) explicit_auxiliary: bool,
    pub(super) claude_agent_id: Option<String>,
    pub(super) claude_parent_agent_id: Option<String>,
    pub(super) parent_session_id: Option<String>,
    pub(super) client_app: Option<String>,
    pub(super) session_id_source: Option<String>,
}

pub(super) fn metadata_identity(value: &Value) -> MetadataIdentity {
    let Some(user_id) = value
        .get("metadata")
        .and_then(|metadata| metadata.get("user_id"))
        .and_then(Value::as_str)
    else {
        return MetadataIdentity::default();
    };

    if let Ok(parsed) = sonic_rs::from_str::<Value>(user_id)
        && parsed.is_object()
    {
        return MetadataIdentity {
            codex_turn: None,
            session_id: parsed
                .get("session_id")
                .and_then(Value::as_str)
                .and_then(bounded_identity),
            parent_session_id: parsed
                .get("parent_session_id")
                .and_then(Value::as_str)
                .and_then(bounded_identity),
        };
    }
    if let Some((_, rest)) = user_id.rsplit_once("_session_")
        && let Some(id) = bounded_identity(rest.trim())
    {
        return MetadataIdentity {
            session_id: Some(id),
            parent_session_id: None,
            codex_turn: None,
        };
    }
    if uuid::Uuid::parse_str(user_id.trim()).is_ok() {
        return MetadataIdentity {
            session_id: bounded_identity(user_id.trim()),
            parent_session_id: None,
            codex_turn: None,
        };
    }
    MetadataIdentity::default()
}

pub(crate) fn bounded_identity(value: &str) -> Option<String> {
    (!value.is_empty() && value.len() <= MAX_IDENTITY_VALUE_BYTES).then(|| value.to_owned())
}

pub(crate) fn header_identity(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get(name)?.to_str().ok().and_then(bounded_identity)
}

pub(super) fn client_metadata_session_identity(value: &Value) -> Option<(String, &'static str)> {
    ["/client_metadata/session_id", "/client_metadata/session-id"]
        .into_iter()
        .find_map(|pointer| {
            value
                .pointer(pointer)
                .and_then(Value::as_str)
                .and_then(bounded_identity)
                .map(|session_id| (session_id, "client_metadata.session_id"))
        })
}

const SHARED_SESSION_HEADERS: [&str; 12] = [
    "x-claude-code-session-id",
    "x-claude-session-id",
    "x-hermes-session-id",
    "x-aside-provider-session-id",
    "x-aside-session-id",
    "x-session-affinity",
    "x-opencode-session-id",
    "x-opencode-session",
    "x-session-id",
    "session_id",
    "session-id",
    "conversation_id",
];

fn shared_session_headers(headers: &HeaderMap) -> Option<(String, &'static str)> {
    SHARED_SESSION_HEADERS
        .into_iter()
        .find_map(|header| header_identity(headers, header).map(|value| (value, header)))
}

fn shared_body_session_fallbacks(
    headers: &HeaderMap,
    metadata: &MetadataIdentity,
    value: Option<&Value>,
) -> Option<(String, &'static str)> {
    headers
        .get("x-codex-turn-metadata")
        .filter(|raw| raw.as_bytes().len() <= 4096)
        .and(metadata.codex_turn.as_ref())
        .and_then(|turn| turn.get("session_id"))
        .and_then(Value::as_str)
        .and_then(bounded_identity)
        .map(|session_id| (session_id, "x-codex-turn-metadata"))
        .or_else(|| value.and_then(hermes_body_session_identity))
        .or_else(|| value.and_then(client_metadata_session_identity))
        .or_else(|| {
            metadata
                .session_id
                .clone()
                .map(|session_id| (session_id, "metadata.user_id"))
        })
}

pub(super) fn request_session_identity_for_capability(
    headers: &HeaderMap,
    metadata: &MetadataIdentity,
    value: Option<&Value>,
    capability: Option<ProviderCapability>,
) -> Option<(String, &'static str)> {
    match capability.map(ProviderCapability::provider) {
        Some(Provider::Xai) => crate::xai::session::resolve_xai_session_identity(
            headers,
            metadata,
            value,
            shared_session_headers,
            shared_body_session_fallbacks,
        ),
        Some(Provider::Gemini) => shared_session_headers(headers)
            .or_else(|| {
                header_identity(headers, "x-client-session-id")
                    .map(|session_id| (session_id, "x-client-session-id"))
            })
            .or_else(|| shared_body_session_fallbacks(headers, metadata, value))
            .or_else(|| value.and_then(gemini_body_session_identity)),
        _ => request_session_identity(headers, metadata, value),
    }
}

fn gemini_body_session_identity(value: &Value) -> Option<(String, &'static str)> {
    [
        Some(value),
        value.get("request"),
        value.get("generateContentRequest"),
    ]
    .into_iter()
    .flatten()
    .find_map(|request| {
        [
            ("/labels/session_id", "labels.session_id"),
            ("/labels/sessionId", "labels.sessionId"),
            ("/metadata/session_id", "metadata.session_id"),
            ("/metadata/sessionId", "metadata.sessionId"),
            ("/session_id", "session_id"),
            ("/sessionId", "sessionId"),
        ]
        .into_iter()
        .find_map(|(pointer, source)| {
            request
                .pointer(pointer)
                .and_then(Value::as_str)
                .filter(|session_id| !session_id.trim().is_empty())
                .and_then(bounded_identity)
                .map(|session_id| (session_id, source))
        })
    })
}

pub(super) fn request_session_identity(
    headers: &HeaderMap,
    metadata: &MetadataIdentity,
    value: Option<&Value>,
) -> Option<(String, &'static str)> {
    shared_session_headers(headers)
        .or_else(|| shared_body_session_fallbacks(headers, metadata, value))
}

pub(super) fn derived_parent_session_id(session_id: &str) -> Option<String> {
    if let Some(rest) = session_id.strip_prefix("aside:worker:")
        && let Some((parent, profile)) = rest.split_once(':')
        && !parent.is_empty()
        && !profile.is_empty()
    {
        return bounded_identity(parent);
    }
    for marker in [":side:", ":spec:", ":btw:"] {
        if let Some((parent, suffix)) = session_id.split_once(marker)
            && !parent.is_empty()
            && !suffix.is_empty()
        {
            return bounded_identity(parent);
        }
    }
    None
}

fn session_metadata(headers: &HeaderMap, value: Option<&Value>) -> MetadataIdentity {
    let mut metadata = value.map(metadata_identity).unwrap_or_default();
    // Codex caps the turn envelope at 8096 bytes. Routing keeps its original
    // 4096-byte admission limit even when the observer can read more.
    let raw = match headers.get("x-codex-turn-metadata") {
        Some(header) => header.to_str().ok(),
        None => value
            .and_then(|v| v.pointer("/client_metadata/x-codex-turn-metadata"))
            .and_then(Value::as_str),
    };
    metadata.codex_turn = raw
        .filter(|raw| raw.len() <= 8096)
        .and_then(|raw| sonic_rs::from_str(raw).ok());
    metadata
}

pub(super) fn routing_session_id(
    headers: &HeaderMap,
    body: &Value,
    capability: ProviderCapability,
) -> Option<String> {
    request_session_identity_for_capability(
        headers,
        &session_metadata(headers, Some(body)),
        Some(body),
        Some(capability),
    )
    .map(|(id, _)| id)
}

pub(super) fn request_identity_metadata(
    headers: &HeaderMap,
    value: Option<&Value>,
    capability: Option<ProviderCapability>,
) -> RequestIdentityMetadata {
    let metadata = session_metadata(headers, value);
    let (observed_session_id, session_id_source) =
        match request_session_identity_for_capability(headers, &metadata, value, capability) {
            Some((session_id, source)) => (Some(session_id), Some(source.to_owned())),
            None => (None, None),
        };
    let claude_agent_id = header_identity(headers, "x-claude-code-agent-id");
    let claude_parent_agent_id = header_identity(headers, "x-claude-code-parent-agent-id");
    let originator = header_identity(headers, "originator");
    let client_app = header_identity(headers, "x-app").or_else(|| {
        originator.as_ref().and_then(|value| {
            let trimmed = value.trim();
            (trimmed.len() >= 5 && trimmed.as_bytes()[..5].eq_ignore_ascii_case(b"codex"))
                .then(|| trimmed.to_owned())
        })
    });
    let codex_parent_thread_id = header_identity(headers, "x-codex-parent-thread-id");
    let parent_session_id = header_identity(headers, "x-parent-session-id")
        .or_else(|| header_identity(headers, "x-opencode-parent-session-id"))
        .or_else(|| codex_parent_thread_id.clone())
        .or_else(|| metadata.parent_session_id.clone())
        .or_else(|| {
            observed_session_id
                .as_deref()
                .and_then(derived_parent_session_id)
        })
        .filter(|parent| observed_session_id.as_deref() != Some(parent.as_str()));
    let claude_request_class = header_identity(headers, "x-claude-code-request-class");
    let explicit_request_class = claude_request_class.clone();
    let explicit_auxiliary = claude_request_class
        .as_deref()
        .is_some_and(|class| class.trim().eq_ignore_ascii_case("auxiliary"));
    let subagent_header = header_identity(headers, "x-openai-subagent");
    let user_agent = header_identity(headers, "user-agent");
    let codex_signals = CodexRequestSignals {
        subagent_header: subagent_header.as_deref(),
        guardian_header: header_identity(headers, "x-codex-guardian").is_some(),
        has_parent_thread: codex_parent_thread_id.is_some(),
        originator: originator.as_deref(),
        user_agent: user_agent.as_deref(),
        has_codex_turn_metadata: header_identity(headers, "x-codex-turn-metadata").is_some(),
    };
    let is_compact_endpoint = capability.is_some_and(ProviderCapability::is_compaction);
    let (policy_kind, observation) = crate::request_classification::classify_and_observe_harness(
        value,
        observed_session_id.as_deref(),
        parent_session_id.as_deref(),
        claude_agent_id.is_some(),
        claude_request_class.as_deref(),
        is_compact_endpoint,
        Some(&codex_signals),
        headers,
    );
    let request_kind = if capability == Some(ProviderCapability::GeminiCountTokens) {
        Some("count_tokens")
    } else {
        policy_kind
    }
    .map(str::to_owned);
    let sticky_seed = observation.sticky_seed;
    let harness_identity = observation::resolve(
        observation,
        headers,
        value,
        capability,
        observed_session_id
            .as_deref()
            .zip(session_id_source.as_deref()),
        &metadata,
        request_kind.as_deref(),
    );

    RequestIdentityMetadata {
        harness_identity: Some(Box::new(harness_identity)),
        sticky_seed,
        thread_id: observed_session_id.clone(),
        observed_session_id,
        request_kind,
        explicit_request_class,
        explicit_auxiliary,
        claude_agent_id,
        claude_parent_agent_id,
        parent_session_id,
        client_app,
        session_id_source,
    }
}

pub(super) fn hermes_body_session_identity(value: &Value) -> Option<(String, &'static str)> {
    let tags = value.get("tags").and_then(Value::as_array)?;
    if !tags
        .iter()
        .any(|tag| tag.as_str() == Some(HERMES_PRODUCT_TAG))
    {
        return None;
    }

    value
        .get("session_id")
        .and_then(Value::as_str)
        .and_then(bounded_identity)
        .map(|session_id| (session_id, "session_id"))
        .or_else(|| {
            tags.iter().filter_map(Value::as_str).find_map(|tag| {
                tag.strip_prefix(HERMES_CONVERSATION_TAG_PREFIX)
                    .and_then(bounded_identity)
                    .map(|session_id| (session_id, "tags.conversation"))
            })
        })
}

#[cfg(test)]
mod gemini_request_identity_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn gemini_session_headers_keep_shared_precedence() {
        let capability = Some(ProviderCapability::GeminiGenerateContent);
        let body = json!({"labels": {"session_id": "body-id"}});
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("x-client-session-id", "client-id"),
            ("session_id", "shared-id"),
            ("x-session-id", "header-id"),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
            let identity = request_identity_metadata(&headers, Some(&body), capability);
            assert_eq!(identity.thread_id.as_deref(), Some(value));
            assert_eq!(identity.session_id_source.as_deref(), Some(name));
        }
    }

    #[test]
    fn gemini_session_body_aliases_are_bounded_and_provider_specific() {
        for (body, source) in [
            (json!({"labels": {"session_id": "id"}}), "labels.session_id"),
            (json!({"labels": {"sessionId": "id"}}), "labels.sessionId"),
            (
                json!({"metadata": {"session_id": "id"}}),
                "metadata.session_id",
            ),
            (
                json!({"metadata": {"sessionId": "id"}}),
                "metadata.sessionId",
            ),
            (json!({"request": {"session_id": "id"}}), "session_id"),
            (json!({"request": {"sessionId": "id"}}), "sessionId"),
            (json!({"sessionId": "id"}), "sessionId"),
        ] {
            let identity = request_identity_metadata(
                &HeaderMap::new(),
                Some(&body),
                Some(ProviderCapability::GeminiGenerateContent),
            );
            assert_eq!(identity.observed_session_id.as_deref(), Some("id"));
            assert_eq!(identity.session_id_source.as_deref(), Some(source));
            for capability in [
                ProviderCapability::AnthropicMessages,
                ProviderCapability::OpenaiResponses,
            ] {
                let identity =
                    request_identity_metadata(&HeaderMap::new(), Some(&body), Some(capability));
                assert_eq!(identity.observed_session_id, None);
            }
        }

        let body = json!({
            "labels": {"session_id": "x".repeat(MAX_IDENTITY_VALUE_BYTES + 1), "sessionId": " "},
            "metadata": {"session_id": false},
        });
        let identity = request_identity_metadata(
            &HeaderMap::new(),
            Some(&body),
            Some(ProviderCapability::GeminiGenerateContent),
        );
        assert_eq!(identity.observed_session_id, None);
        assert_eq!(identity.session_id_source, None);
    }

    #[test]
    fn gemini_count_tokens_classifies_without_a_session_or_prompt() {
        let identity = request_identity_metadata(
            &HeaderMap::new(),
            None,
            Some(ProviderCapability::GeminiCountTokens),
        );
        assert_eq!(identity.request_kind.as_deref(), Some("count_tokens"));
    }
}

pub(super) fn is_openai_prewarm_request(body: &Value) -> bool {
    body.get("generate") == Some(&Value::Bool(false))
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct OpenaiSessionHintKey {
    provider: Provider,
    principal_id: String,
    key_sha256: [u8; 32],
}

#[derive(Clone, Copy, Debug)]
struct OpenaiSessionHintEntry {
    upstream_id: Uuid,
    observed_at_unix_secs: u64,
    sequence: u64,
}

#[derive(Clone)]
pub(super) struct OpenaiSessionHintCache {
    next_sequence: Arc<AtomicU64>,
    shards: Arc<
        [Mutex<HashMap<OpenaiSessionHintKey, OpenaiSessionHintEntry>>;
            THREAD_STICKY_SUBAGENT_SHARD_COUNT],
    >,
}

impl OpenaiSessionHintCache {
    pub(super) fn new() -> Self {
        Self {
            next_sequence: Arc::new(AtomicU64::new(0)),
            shards: Arc::new(std::array::from_fn(|_| Mutex::new(HashMap::new()))),
        }
    }

    fn key(provider: Provider, principal_id: &str, raw_key: &str) -> Option<OpenaiSessionHintKey> {
        if raw_key.is_empty() || raw_key.len() > MAX_IDENTITY_VALUE_BYTES {
            return None;
        }
        let key_sha256: [u8; 32] = Sha256::digest(raw_key.as_bytes()).into();
        Some(OpenaiSessionHintKey {
            provider,
            principal_id: principal_id.to_owned(),
            key_sha256,
        })
    }

    fn shard_index(key: &OpenaiSessionHintKey) -> usize {
        let mut hasher = DefaultHasher::new();
        key.hash(&mut hasher);
        (hasher.finish() as usize) % THREAD_STICKY_SUBAGENT_SHARD_COUNT
    }

    pub(super) fn record_for_provider(
        &self,
        provider: Provider,
        principal_id: &str,
        raw_key: &str,
        upstream_id: Uuid,
        now_unix_secs: u64,
    ) {
        let Some(key) = Self::key(provider, principal_id, raw_key) else {
            return;
        };
        let shard = &self.shards[Self::shard_index(&key)];
        let mut shard = shard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed) + 1;
        if !shard.contains_key(&key)
            && shard.len() >= MAX_THREAD_STICKY_SUBAGENTS_PER_SHARD
            && let Some(oldest_key) = shard
                .iter()
                .min_by_key(|(_, entry)| entry.sequence)
                .map(|(k, _)| k.clone())
        {
            shard.remove(&oldest_key);
        }
        shard.insert(
            key,
            OpenaiSessionHintEntry {
                upstream_id,
                observed_at_unix_secs: now_unix_secs,
                sequence,
            },
        );
    }

    pub(super) fn lookup_for_provider(
        &self,
        provider: Provider,
        principal_id: &str,
        raw_key: &str,
        now_unix_secs: u64,
        ttl_secs: u64,
    ) -> Option<Uuid> {
        let key = Self::key(provider, principal_id, raw_key)?;
        let shard = &self.shards[Self::shard_index(&key)];
        let shard = shard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = shard.get(&key)?;
        (now_unix_secs.saturating_sub(entry.observed_at_unix_secs) <= ttl_secs)
            .then_some(entry.upstream_id)
    }

    pub(super) fn clear_for_provider_if_matches(
        &self,
        provider: Provider,
        principal_id: &str,
        raw_key: &str,
        upstream_id: Uuid,
    ) {
        let Some(key) = Self::key(provider, principal_id, raw_key) else {
            return;
        };
        let shard = &self.shards[Self::shard_index(&key)];
        let mut shard = shard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if shard
            .get(&key)
            .is_some_and(|entry| entry.upstream_id == upstream_id)
        {
            shard.remove(&key);
        }
    }
}

pub(crate) const DEFAULT_WS_RATE_LIMIT_COOLDOWN_SECS: u64 = 60;
pub(super) const MAX_WS_RATE_LIMIT_COOLDOWN_SECS: u64 = 18_000;
#[cfg(test)]
const MAX_WS_RATE_LIMIT_COOLDOWN_ENTRIES: usize = 4096;

#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct WsRateLimitCooldownCache {
    active_count: Arc<std::sync::atomic::AtomicUsize>,
    entries: Arc<Mutex<HashMap<Uuid, u64>>>,
}

#[cfg(test)]
impl WsRateLimitCooldownCache {
    pub(crate) fn has_any(&self) -> bool {
        self.active_count.load(Ordering::Relaxed) > 0
    }

    pub(crate) fn is_blocked(&self, upstream_id: Uuid, now_unix_secs: u64) -> bool {
        if !self.has_any() {
            return false;
        }
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries
            .get(&upstream_id)
            .is_some_and(|&blocked_until| blocked_until > now_unix_secs)
    }

    pub(crate) fn record(
        &self,
        upstream_id: Uuid,
        blocked_until_unix_secs: u64,
        now_unix_secs: u64,
    ) {
        if blocked_until_unix_secs <= now_unix_secs {
            return;
        }
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.retain(|_, until| *until > now_unix_secs);
        if !entries.contains_key(&upstream_id)
            && entries.len() >= MAX_WS_RATE_LIMIT_COOLDOWN_ENTRIES
            && let Some(earliest_id) = entries
                .iter()
                .min_by_key(|(_, until)| **until)
                .map(|(id, _)| *id)
        {
            entries.remove(&earliest_id);
        }
        entries
            .entry(upstream_id)
            .and_modify(|existing| *existing = (*existing).max(blocked_until_unix_secs))
            .or_insert(blocked_until_unix_secs);
        self.active_count.store(entries.len(), Ordering::Relaxed);
    }

    pub(crate) fn clear(&self, upstream_id: Uuid) {
        if !self.has_any() {
            return;
        }
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if entries.remove(&upstream_id).is_some() {
            self.active_count.store(entries.len(), Ordering::Relaxed);
        }
    }
}

pub(crate) fn ws_rate_limit_cooldown_secs(
    payload: Option<&Value>,
    retry_after_secs: Option<u64>,
    now_unix_secs: u64,
) -> u64 {
    if let Some(resets_at) = payload.and_then(|value| {
        value
            .pointer("/error/resets_at")
            .or_else(|| value.pointer("/response/error/resets_at"))
            .and_then(Value::as_u64)
    }) && resets_at > now_unix_secs
    {
        return (resets_at - now_unix_secs).clamp(1, MAX_WS_RATE_LIMIT_COOLDOWN_SECS);
    }
    if let Some(resets_in) = payload.and_then(|value| {
        value
            .pointer("/error/resets_in_seconds")
            .or_else(|| value.pointer("/response/error/resets_in_seconds"))
            .and_then(Value::as_u64)
    }) && resets_in > 0
    {
        return resets_in.clamp(1, MAX_WS_RATE_LIMIT_COOLDOWN_SECS);
    }
    if let Some(retry_after) = retry_after_secs.filter(|secs| *secs > 0) {
        return retry_after.clamp(1, MAX_WS_RATE_LIMIT_COOLDOWN_SECS);
    }
    DEFAULT_WS_RATE_LIMIT_COOLDOWN_SECS
}

impl Default for OpenaiSessionHintCache {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod session_hint_tests {
    use super::*;

    #[test]
    fn provider_namespacing_isolates_openai_and_xai_session_hints() {
        let cache = OpenaiSessionHintCache::new();
        let openai_upstream = Uuid::from_u128(1);
        let xai_upstream = Uuid::from_u128(2);
        cache.record_for_provider(Provider::Openai, "p1", "hint-shared", openai_upstream, 100);
        cache.record_for_provider(Provider::Xai, "p1", "hint-shared", xai_upstream, 101);
        assert_eq!(
            cache.lookup_for_provider(Provider::Openai, "p1", "hint-shared", 110, 600),
            Some(openai_upstream)
        );
        assert_eq!(
            cache.lookup_for_provider(Provider::Xai, "p1", "hint-shared", 110, 600),
            Some(xai_upstream)
        );
    }
}
