use cc_lb_domain::Provider;
use http::Method;
use percent_encoding::{percent_decode, percent_decode_str};
use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::Value;

/// Provider operations that may be routed across credentials and upstreams.
/// Provider-owned server state inside these operations is preserved and pinned
/// through upstream affinity; account-bound operations have no capability here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProviderCapability {
    AnthropicMessages,
    AnthropicCountTokens,
    OpenaiResponses,
    GeminiGenerateContent,
    GeminiCountTokens,
    GeminiCachedContentsCreate,
    /// Creates a Gemini interaction, which is one billed model turn.
    GeminiInteractions,
    /// Reads, cancels or deletes an interaction that was already billed.
    GeminiInteractionResource,
    AnthropicModels,
    AnthropicComplete,
    OpenaiResponsesInputTokens,
    OpenaiResponsesCompact,
    OpenaiChatCompletions,
    OpenaiAudioTranscriptions,
    OpenaiRealtimeCall,
    OpenaiRealtimeHangup,
    OpenaiAccountOwned,
    OpenaiStoredResponse,
    OpenaiCompletions,
    OpenaiEmbeddings,
    OpenaiModerations,
    OpenaiAudio,
    OpenaiImages,
    OpenaiModels,
    OpenaiCodexAuxiliary,
    GeminiEmbedContent,
    GeminiPredict,
    GeminiModels,
    GeminiOpenaiChatCompletions,
    GeminiOpenaiEmbeddings,
    GeminiOpenaiImages,
    GeminiOpenaiModels,
    XaiResponses,
    XaiResponsesCompact,
    XaiChatCompletions,
    XaiImages,
    XaiVideos,
    XaiVideoPoll,
    XaiTts,
    XaiModels,
    XaiImageModels,
    MuseMessages,
    MuseCountTokens,
    MuseResponses,
    MuseResponsesInputTokens,
    MuseStoredResponse,
    MuseChatCompletions,
    MuseImages,
    MuseVideos,
    MuseVideoResource,
    MuseFiles,
    MuseContainers,
    MuseModels,
    MuseStatus,
    MuseTranscribe,
    MuseClientModels,
    MuseClientTools,
    Muse3dGeneration,
    Muse3dJob,
}

/// Wire-level request/response schema family, independent of provider identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WireFamily {
    AnthropicMessages,
    AnthropicLegacy,
    Responses,
    ChatCompletions,
    OpenaiLegacy,
    GeminiNative,
    None,
}

/// Wire-level usage formats, independent of the credential used to dispatch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UsageShape {
    AnthropicMessages,
    OpenaiResponses,
    XaiResponses,
    OpenaiChatCompletions,
    XaiChatCompletions,
    OpenaiCompletions,
    OpenaiEmbeddings,
    OpenaiAudio,
    OpenaiImages,
    XaiImages,
    /// Anthropic field names, but cache reads are a subset of input tokens.
    MuseMessages,
    MuseResponses,
    MuseImages,
    MuseVideo,
    MuseTranscribe,
    GeminiGenerateContent,
    GeminiInteractions,
    GeminiEmbed,
    None,
}

impl ProviderCapability {
    pub(crate) const fn provider(self) -> Provider {
        match self {
            Self::AnthropicMessages
            | Self::AnthropicCountTokens
            | Self::AnthropicModels
            | Self::AnthropicComplete => Provider::Anthropic,
            Self::OpenaiResponses
            | Self::OpenaiResponsesInputTokens
            | Self::OpenaiResponsesCompact
            | Self::OpenaiChatCompletions
            | Self::OpenaiAudioTranscriptions
            | Self::OpenaiRealtimeCall
            | Self::OpenaiRealtimeHangup
            | Self::OpenaiAccountOwned
            | Self::OpenaiStoredResponse
            | Self::OpenaiCompletions
            | Self::OpenaiEmbeddings
            | Self::OpenaiModerations
            | Self::OpenaiAudio
            | Self::OpenaiImages
            | Self::OpenaiModels
            | Self::OpenaiCodexAuxiliary => Provider::Openai,
            Self::GeminiGenerateContent
            | Self::GeminiCountTokens
            | Self::GeminiCachedContentsCreate
            | Self::GeminiInteractions
            | Self::GeminiInteractionResource
            | Self::GeminiEmbedContent
            | Self::GeminiPredict
            | Self::GeminiModels
            | Self::GeminiOpenaiChatCompletions
            | Self::GeminiOpenaiEmbeddings
            | Self::GeminiOpenaiImages
            | Self::GeminiOpenaiModels => Provider::Gemini,
            Self::XaiResponses
            | Self::XaiResponsesCompact
            | Self::XaiChatCompletions
            | Self::XaiImages
            | Self::XaiVideos
            | Self::XaiVideoPoll
            | Self::XaiTts
            | Self::XaiModels
            | Self::XaiImageModels => Provider::Xai,
            Self::MuseMessages
            | Self::MuseCountTokens
            | Self::MuseResponses
            | Self::MuseResponsesInputTokens
            | Self::MuseStoredResponse
            | Self::MuseChatCompletions
            | Self::MuseImages
            | Self::MuseVideos
            | Self::MuseVideoResource
            | Self::MuseFiles
            | Self::MuseContainers
            | Self::MuseModels
            | Self::MuseStatus
            | Self::MuseTranscribe
            | Self::MuseClientModels
            | Self::MuseClientTools
            | Self::Muse3dGeneration
            | Self::Muse3dJob => Provider::Muse,
        }
    }

    /// The Interactions API has its own error envelope and stream events.
    pub(crate) const fn is_interactions(self) -> bool {
        matches!(
            self,
            Self::GeminiInteractions | Self::GeminiInteractionResource
        )
    }

    /// Requests whose generated audio a Gemini model may bill at a flat fee.
    pub(crate) const fn generates_gemini_content(self) -> bool {
        matches!(self, Self::GeminiGenerateContent | Self::GeminiInteractions)
    }

    pub(crate) const fn is_chat_completions_wire(self) -> bool {
        matches!(
            self,
            Self::OpenaiChatCompletions | Self::XaiChatCompletions | Self::MuseChatCompletions
        )
    }

    #[deny(clippy::wildcard_enum_match_arm)]
    pub(crate) const fn wire(self) -> WireFamily {
        match self {
            Self::AnthropicMessages
            | Self::AnthropicCountTokens
            | Self::MuseMessages
            | Self::MuseCountTokens => WireFamily::AnthropicMessages,
            Self::AnthropicComplete => WireFamily::AnthropicLegacy,
            Self::OpenaiResponses
            | Self::OpenaiResponsesInputTokens
            | Self::OpenaiResponsesCompact
            | Self::XaiResponses
            | Self::XaiResponsesCompact
            | Self::MuseResponses
            | Self::MuseResponsesInputTokens => WireFamily::Responses,
            Self::OpenaiChatCompletions
            | Self::GeminiOpenaiChatCompletions
            | Self::XaiChatCompletions
            | Self::MuseChatCompletions => WireFamily::ChatCompletions,
            Self::OpenaiCompletions
            | Self::OpenaiEmbeddings
            | Self::OpenaiModerations
            | Self::OpenaiAudioTranscriptions
            | Self::OpenaiAudio
            | Self::OpenaiImages
            | Self::OpenaiRealtimeCall
            | Self::OpenaiRealtimeHangup
            | Self::OpenaiAccountOwned
            | Self::OpenaiStoredResponse
            | Self::OpenaiCodexAuxiliary
            | Self::GeminiOpenaiEmbeddings
            | Self::GeminiOpenaiImages
            | Self::XaiImages
            | Self::XaiVideos
            | Self::XaiVideoPoll
            | Self::XaiTts
            | Self::MuseStoredResponse
            | Self::MuseImages
            | Self::MuseVideos
            | Self::MuseVideoResource
            | Self::MuseFiles
            | Self::MuseContainers
            | Self::MuseTranscribe
            | Self::MuseClientTools
            | Self::Muse3dGeneration
            | Self::Muse3dJob => WireFamily::OpenaiLegacy,
            Self::GeminiGenerateContent
            | Self::GeminiCountTokens
            | Self::GeminiCachedContentsCreate
            | Self::GeminiInteractions
            | Self::GeminiEmbedContent
            | Self::GeminiPredict => WireFamily::GeminiNative,
            Self::AnthropicModels
            | Self::OpenaiModels
            | Self::GeminiModels
            | Self::GeminiOpenaiModels
            | Self::XaiModels
            | Self::XaiImageModels
            | Self::MuseModels
            | Self::MuseStatus
            | Self::MuseClientModels
            | Self::GeminiInteractionResource => WireFamily::None,
        }
    }

    #[deny(clippy::wildcard_enum_match_arm)]
    pub(crate) const fn is_compaction(self) -> bool {
        match self {
            Self::OpenaiResponsesCompact | Self::XaiResponsesCompact => true,
            Self::AnthropicMessages
            | Self::AnthropicCountTokens
            | Self::AnthropicModels
            | Self::AnthropicComplete
            | Self::OpenaiResponses
            | Self::OpenaiResponsesInputTokens
            | Self::OpenaiChatCompletions
            | Self::OpenaiAudioTranscriptions
            | Self::OpenaiRealtimeCall
            | Self::OpenaiRealtimeHangup
            | Self::OpenaiAccountOwned
            | Self::OpenaiStoredResponse
            | Self::OpenaiCompletions
            | Self::OpenaiEmbeddings
            | Self::OpenaiModerations
            | Self::OpenaiAudio
            | Self::OpenaiImages
            | Self::OpenaiModels
            | Self::OpenaiCodexAuxiliary
            | Self::GeminiGenerateContent
            | Self::GeminiCountTokens
            | Self::GeminiCachedContentsCreate
            | Self::GeminiInteractions
            | Self::GeminiInteractionResource
            | Self::GeminiEmbedContent
            | Self::GeminiPredict
            | Self::GeminiModels
            | Self::GeminiOpenaiChatCompletions
            | Self::GeminiOpenaiEmbeddings
            | Self::GeminiOpenaiImages
            | Self::GeminiOpenaiModels
            | Self::XaiResponses
            | Self::XaiChatCompletions
            | Self::XaiImages
            | Self::XaiVideos
            | Self::XaiVideoPoll
            | Self::XaiTts
            | Self::XaiModels
            | Self::XaiImageModels
            | Self::MuseMessages
            | Self::MuseCountTokens
            | Self::MuseResponses
            | Self::MuseResponsesInputTokens
            | Self::MuseStoredResponse
            | Self::MuseChatCompletions
            | Self::MuseImages
            | Self::MuseVideos
            | Self::MuseVideoResource
            | Self::MuseFiles
            | Self::MuseContainers
            | Self::MuseModels
            | Self::MuseStatus
            | Self::MuseTranscribe
            | Self::MuseClientModels
            | Self::MuseClientTools
            | Self::Muse3dGeneration
            | Self::Muse3dJob => false,
        }
    }

    /// Returns whether successful completion of this operation reflects real
    /// inference/generation compute health and may claim recovery probes or
    /// decay overload CUSUM. Metadata/catalog/token-count/polling routes stay
    /// excluded so e.g. `GET /v1/models` 200 cannot heal an overloaded inference
    /// upstream.
    #[deny(clippy::wildcard_enum_match_arm)]
    pub(crate) const fn counts_for_health_recovery(self) -> bool {
        match self {
            Self::AnthropicMessages
            | Self::AnthropicComplete
            | Self::OpenaiResponses
            | Self::OpenaiResponsesCompact
            | Self::OpenaiChatCompletions
            | Self::OpenaiAudioTranscriptions
            | Self::OpenaiRealtimeCall
            | Self::OpenaiCompletions
            | Self::OpenaiEmbeddings
            | Self::OpenaiModerations
            | Self::OpenaiAudio
            | Self::OpenaiImages
            | Self::GeminiGenerateContent
            | Self::GeminiInteractions
            | Self::GeminiEmbedContent
            | Self::GeminiPredict
            | Self::GeminiOpenaiChatCompletions
            | Self::GeminiOpenaiEmbeddings
            | Self::GeminiOpenaiImages
            | Self::XaiResponses
            | Self::XaiResponsesCompact
            | Self::XaiChatCompletions
            | Self::XaiImages
            | Self::XaiVideos
            | Self::XaiTts
            | Self::MuseMessages
            | Self::MuseResponses
            | Self::MuseChatCompletions
            | Self::MuseImages
            | Self::MuseVideos
            | Self::MuseTranscribe
            | Self::Muse3dGeneration => true,
            Self::AnthropicCountTokens
            | Self::AnthropicModels
            | Self::OpenaiResponsesInputTokens
            | Self::OpenaiRealtimeHangup
            | Self::OpenaiAccountOwned
            | Self::OpenaiStoredResponse
            | Self::OpenaiModels
            | Self::OpenaiCodexAuxiliary
            | Self::GeminiCountTokens
            | Self::GeminiCachedContentsCreate
            | Self::GeminiInteractionResource
            | Self::GeminiModels
            | Self::GeminiOpenaiModels
            | Self::XaiVideoPoll
            | Self::XaiModels
            | Self::XaiImageModels
            | Self::MuseCountTokens
            | Self::MuseResponsesInputTokens
            | Self::MuseStoredResponse
            | Self::MuseVideoResource
            | Self::MuseFiles
            | Self::MuseContainers
            | Self::MuseModels
            | Self::MuseStatus
            | Self::MuseClientModels
            | Self::MuseClientTools
            | Self::Muse3dJob => false,
        }
    }

    pub(crate) const fn usage_shape(self) -> UsageShape {
        match self {
            Self::AnthropicMessages => UsageShape::AnthropicMessages,
            Self::OpenaiResponses | Self::OpenaiResponsesCompact => UsageShape::OpenaiResponses,
            Self::XaiResponses | Self::XaiResponsesCompact => UsageShape::XaiResponses,
            Self::OpenaiChatCompletions
            | Self::GeminiOpenaiChatCompletions
            | Self::MuseChatCompletions => UsageShape::OpenaiChatCompletions,
            Self::MuseMessages => UsageShape::MuseMessages,
            Self::MuseResponses | Self::MuseStoredResponse => UsageShape::MuseResponses,
            Self::MuseImages => UsageShape::MuseImages,
            Self::MuseVideoResource => UsageShape::MuseVideo,
            Self::MuseTranscribe => UsageShape::MuseTranscribe,
            Self::XaiChatCompletions => UsageShape::XaiChatCompletions,
            Self::OpenaiCompletions => UsageShape::OpenaiCompletions,
            Self::OpenaiEmbeddings | Self::GeminiOpenaiEmbeddings => UsageShape::OpenaiEmbeddings,
            Self::OpenaiAudioTranscriptions | Self::OpenaiAudio => UsageShape::OpenaiAudio,
            Self::OpenaiImages => UsageShape::OpenaiImages,
            Self::XaiImages => UsageShape::XaiImages,
            Self::GeminiGenerateContent => UsageShape::GeminiGenerateContent,
            Self::GeminiInteractions => UsageShape::GeminiInteractions,
            Self::GeminiEmbedContent => UsageShape::GeminiEmbed,
            Self::AnthropicCountTokens
            | Self::AnthropicModels
            | Self::AnthropicComplete
            | Self::OpenaiResponsesInputTokens
            | Self::OpenaiModerations
            | Self::OpenaiModels
            | Self::OpenaiCodexAuxiliary
            | Self::OpenaiRealtimeCall
            | Self::OpenaiRealtimeHangup
            | Self::OpenaiAccountOwned
            | Self::OpenaiStoredResponse
            | Self::GeminiCountTokens
            | Self::GeminiCachedContentsCreate
            // An interaction repeats the usage its creation was billed for.
            | Self::GeminiInteractionResource
            | Self::GeminiPredict
            | Self::GeminiModels
            | Self::GeminiOpenaiImages
            | Self::GeminiOpenaiModels
            | Self::XaiVideos
            | Self::XaiVideoPoll
            | Self::XaiTts
            | Self::XaiModels
            | Self::XaiImageModels
            | Self::MuseCountTokens
            | Self::MuseResponsesInputTokens
            | Self::MuseVideos
            | Self::MuseFiles
            | Self::MuseContainers
            | Self::MuseModels
            | Self::MuseStatus
            | Self::MuseClientModels
            | Self::MuseClientTools
            | Self::Muse3dGeneration
            | Self::Muse3dJob => UsageShape::None,
        }
    }
}

/// The operation cc-lb serves for `path`. Ambiguous paths have none.
pub(crate) fn classify(
    method: &Method,
    path: &str,
    scope: Option<Provider>,
) -> Option<ProviderCapability> {
    is_forwardable_path(path)
        .then(|| classify_spelling(method, path, scope))
        .flatten()
}

/// New operations require an explicit matching provider scope. Shared legacy
/// routes retain their original operation set.
pub(crate) fn classify_spelling(
    method: &Method,
    path: &str,
    scope: Option<Provider>,
) -> Option<ProviderCapability> {
    use ProviderCapability as C;
    // Muse shares path names with both legacy protocols but is a separate
    // provider, so its scope is decided first.
    if scope == Some(Provider::Muse) {
        return classify_muse(method, path);
    }
    let legacy = if method == Method::POST {
        match path {
            "/v1/responses" => Some(if scope == Some(Provider::Xai) {
                C::XaiResponses
            } else {
                C::OpenaiResponses
            }),
            "/v1/messages" => Some(C::AnthropicMessages),
            "/v1/messages/count_tokens" => Some(C::AnthropicCountTokens),
            path if legacy_gemini_action(path, "countTokens") => Some(C::GeminiCountTokens),
            path if legacy_gemini_action(path, "generateContent")
                || legacy_gemini_action(path, "streamGenerateContent") =>
            {
                Some(C::GeminiGenerateContent)
            }
            _ => None,
        }
    } else {
        None
    };
    if let Some(capability) = legacy {
        return scope
            .is_none_or(|provider| provider == capability.provider())
            .then_some(capability);
    }
    match scope? {
        Provider::Muse => classify_muse(method, path),
        Provider::Xai => match (method, path) {
            (&Method::POST, "/v1/responses/compact") => Some(C::XaiResponsesCompact),
            (&Method::POST, "/v1/chat/completions") => Some(C::XaiChatCompletions),
            (&Method::POST, "/v1/images/generations" | "/v1/images/edits") => Some(C::XaiImages),
            (&Method::POST, "/v1/videos/generations") => Some(C::XaiVideos),
            (&Method::GET, path)
                if safe_openai_resource_path(path)
                    && path.strip_prefix("/v1/videos/").is_some_and(|id| {
                        !id.is_empty() && !id.contains('/') && id != "generations"
                    }) =>
            {
                Some(C::XaiVideoPoll)
            }
            (&Method::POST, "/v1/tts") => Some(C::XaiTts),
            (&Method::GET, path)
                if (model_catalog(path, "/v1/models", false)
                    || model_catalog(path, "/v1/image-generation-models", false))
                    && safe_openai_resource_path(path) =>
            {
                Some(if path.starts_with("/v1/image-generation-models") {
                    C::XaiImageModels
                } else {
                    C::XaiModels
                })
            }
            _ => None,
        },
        Provider::Anthropic => match (method, path) {
            (&Method::GET, path) if model_catalog(path, "/v1/models", false) => {
                Some(C::AnthropicModels)
            }
            (&Method::POST, "/v1/complete") => Some(C::AnthropicComplete),
            _ => None,
        },
        Provider::Openai => match (method, path) {
            (&Method::POST, "/v1/responses/input_tokens") => Some(C::OpenaiResponsesInputTokens),
            (&Method::POST, "/v1/responses/compact") => Some(C::OpenaiResponsesCompact),
            (&Method::POST, "/v1/chat/completions") => Some(C::OpenaiChatCompletions),
            (&Method::POST, "/v1/completions") => Some(C::OpenaiCompletions),
            (&Method::POST, "/v1/embeddings") => Some(C::OpenaiEmbeddings),
            (&Method::POST, "/v1/moderations") => Some(C::OpenaiModerations),
            (&Method::POST, "/v1/audio/transcriptions") => Some(C::OpenaiAudioTranscriptions),
            (&Method::POST, "/v1/audio/speech" | "/v1/audio/translations") => Some(C::OpenaiAudio),
            (
                &Method::POST,
                "/v1/images/generations" | "/v1/images/edits" | "/v1/images/variations",
            ) => Some(C::OpenaiImages),
            (&Method::GET, path) if model_catalog(path, "/v1/models", false) => {
                Some(C::OpenaiModels)
            }
            (&Method::POST, "/v1/alpha/search") => Some(C::OpenaiCodexAuxiliary),
            (&Method::POST, "/v1/realtime/calls") => Some(C::OpenaiRealtimeCall),
            (&Method::POST, path)
                if safe_openai_resource_path(path)
                    && path.starts_with("/v1/realtime/calls/")
                    && path.ends_with("/hangup")
                    && path
                        .strip_prefix("/v1/realtime/calls/")
                        .and_then(|rest| rest.strip_suffix("/hangup"))
                        .is_some_and(|id| !id.is_empty() && !id.contains('/')) =>
            {
                Some(C::OpenaiRealtimeHangup)
            }
            (method, path) if openai_stored_or_account_owned(method, path) => {
                Some(if path.starts_with("/v1/responses/") {
                    C::OpenaiStoredResponse
                } else {
                    C::OpenaiAccountOwned
                })
            }
            _ => None,
        },
        Provider::Gemini => match (method, path) {
            (&Method::POST, "/v1beta/cachedContents") => Some(C::GeminiCachedContentsCreate),
            (&Method::POST, "/v1beta/interactions" | "/v1/interactions") => {
                Some(C::GeminiInteractions)
            }
            (method, path) if is_gemini_interaction_resource(method, path) => {
                Some(C::GeminiInteractionResource)
            }
            (&Method::POST, path)
                if gemini_action(path, "embedContent")
                    || gemini_action(path, "batchEmbedContents") =>
            {
                Some(C::GeminiEmbedContent)
            }
            (&Method::POST, path) if gemini_action(path, "predict") => Some(C::GeminiPredict),
            (&Method::GET, path)
                if model_catalog(path, "/v1beta/models", true)
                    || model_catalog(path, "/v1/models", true) =>
            {
                Some(C::GeminiModels)
            }
            (&Method::POST, "/v1beta/openai/chat/completions") => {
                Some(C::GeminiOpenaiChatCompletions)
            }
            (&Method::POST, "/v1beta/openai/embeddings") => Some(C::GeminiOpenaiEmbeddings),
            (&Method::POST, "/v1beta/openai/images/generations") => Some(C::GeminiOpenaiImages),
            (&Method::GET, path) if model_catalog(path, "/v1beta/openai/models", true) => {
                Some(C::GeminiOpenaiModels)
            }
            _ => None,
        },
    }
}

/// The part of an Interactions API path below the collection.
fn gemini_interactions_suffix(path: &str) -> Option<&str> {
    path.strip_prefix("/v1beta/interactions")
        .or_else(|| path.strip_prefix("/v1/interactions"))
        .filter(|suffix| suffix.is_empty() || suffix.starts_with('/'))
}

/// Whether a path relative to the `/gemini` scope belongs to the Interactions
/// API, whose error envelope differs from every other Gemini route.
pub fn is_gemini_interactions_path(path: &str) -> bool {
    gemini_interactions_suffix(path).is_some()
}

/// The ID and the action that an interaction path names.
fn gemini_interaction_target(path: &str) -> Option<(&str, Option<&str>)> {
    let target = gemini_interactions_suffix(path)?.strip_prefix('/')?;
    if !safe_openai_resource_path(path) {
        return None;
    }
    Some(match target.split_once('/') {
        Some((id, action)) => (id, Some(action)),
        None => (target, None),
    })
}

pub(crate) fn gemini_interaction_id(path: &str) -> Option<&str> {
    gemini_interaction_target(path).map(|(id, _)| id)
}

fn is_gemini_interaction_resource(method: &Method, path: &str) -> bool {
    matches!(
        (method.as_str(), gemini_interaction_target(path)),
        ("GET" | "DELETE", Some((_, None))) | ("POST", Some((_, Some("cancel"))))
    )
}

/// The fields that decide how cc-lb routes, limits and bills an interaction.
/// Deserializing fails when one of them is repeated, however it is escaped.
#[derive(Deserialize)]
#[expect(dead_code, reason = "only the presence of each field matters")]
struct InteractionControls {
    model: Option<IgnoredAny>,
    agent: Option<IgnoredAny>,
    background: Option<IgnoredAny>,
    store: Option<IgnoredAny>,
    stream: Option<IgnoredAny>,
    previous_interaction_id: Option<IgnoredAny>,
    cached_content: Option<IgnoredAny>,
}

/// Why cc-lb refuses an interaction it could route. `body` is `raw` parsed.
///
/// Background work and agent runs outlive the request that cc-lb bills and
/// limits. Google receives `raw`, so a field that `body` holds only once must
/// not appear there twice.
pub(crate) fn unsupported_interaction_message(body: &Value, raw: &[u8]) -> Option<&'static str> {
    if body.get("background").and_then(Value::as_bool) == Some(true) {
        return Some("`background: true` is not supported by cc-lb for Gemini interactions");
    }
    if body.get("agent").is_some_and(|agent| !agent.is_null()) {
        return Some("`agent` is not supported by cc-lb for Gemini interactions; use `model`");
    }
    // `raw` is valid JSON and every field is optional, so only a repeated
    // field can fail.
    if body.is_object() && sonic_rs::from_slice::<InteractionControls>(raw).is_err() {
        return Some(
            "`model`, `agent`, `background`, `store`, `stream`, `previous_interaction_id` and \
             `cached_content` may each appear only once",
        );
    }
    None
}

/// Streaming intent of a stored-object retrieval, which is in the query.
pub(crate) fn query_requests_stream(
    capability: Option<ProviderCapability>,
    query: Option<&str>,
) -> bool {
    matches!(
        capability,
        Some(
            ProviderCapability::MuseStoredResponse | ProviderCapability::GeminiInteractionResource
        )
    ) && query.is_some_and(|query| {
        url::form_urlencoded::parse(query.as_bytes())
            .any(|(name, value)| name == "stream" && value == "true")
    })
}

fn classify_muse(method: &Method, path: &str) -> Option<ProviderCapability> {
    use ProviderCapability as C;
    if !safe_openai_resource_path(path) {
        return None;
    }
    let segments = path.strip_prefix('/')?.split('/').collect::<Vec<_>>();
    let capability = match (method.as_str(), segments.as_slice()) {
        ("POST", ["v1", "messages"]) => C::MuseMessages,
        ("POST", ["v1", "messages", "count_tokens"]) => C::MuseCountTokens,
        ("POST", ["v1", "responses"]) => C::MuseResponses,
        ("POST", ["v1", "responses", "input_tokens"]) => C::MuseResponsesInputTokens,
        (_, ["v1", "responses", "input_tokens" | "compact", ..]) => return None,
        ("GET" | "DELETE", ["v1", "responses", _]) | ("POST", ["v1", "responses", _, "cancel"]) => {
            C::MuseStoredResponse
        }
        ("POST", ["v1", "chat", "completions"]) => C::MuseChatCompletions,
        ("POST", ["v1", "images", "generations" | "edits"]) => C::MuseImages,
        ("POST", ["v1", "videos"]) => C::MuseVideos,
        ("GET", ["v1", "videos"] | ["v1", "videos", _] | ["v1", "videos", _, "content"]) => {
            C::MuseVideoResource
        }
        ("GET" | "POST", ["v1", "files"])
        | ("GET" | "DELETE", ["v1", "files", _])
        | ("GET", ["v1", "files", _, "content"]) => C::MuseFiles,
        ("GET", ["v1", "containers"] | ["v1", "containers", _])
        | ("GET" | "POST", ["v1", "containers", _, "files"])
        | ("GET" | "DELETE", ["v1", "containers", _, "files", _])
        | ("GET", ["v1", "containers", _, "files", _, "content"]) => C::MuseContainers,
        ("GET", ["v1", "models"] | ["v1", "models", _]) => C::MuseModels,
        ("GET", ["v1", "status"]) => C::MuseStatus,
        ("POST", ["v1", "asr", "transcribe"]) => C::MuseTranscribe,
        ("POST", ["v1", "3d", "generation"]) => C::Muse3dGeneration,
        (_, ["v1", "3d", "generation", ..]) => return None,
        ("GET", ["v1", "3d"] | ["v1", "3d", _])
        | ("GET", ["v1", "3d", _, "artifacts", _, "content"]) => C::Muse3dJob,
        ("GET", ["muse-code", "models"]) => C::MuseClientModels,
        ("POST", ["muse-code", "search" | "browser_open"]) => C::MuseClientTools,
        _ => return None,
    };
    Some(capability)
}

/// Validates resource paths before they participate in capability or affinity
/// routing: every segment after the leading `/` is non-empty, not a
/// dot-segment, and limited to `[A-Za-z0-9_.:-]`, so URL normalization can never
/// turn a classified path into a different operation.
pub(crate) fn safe_openai_resource_path(path: &str) -> bool {
    path.strip_prefix('/').is_some_and(|rest| {
        rest.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
        })
    })
}

/// Returns whether an HTTP route names a Gemini operation without an explicit
/// provider scope. Errors use this to pick the envelope, also for a path that
/// is not served.
pub fn is_unscoped_gemini_http_route(method: &Method, path: &str) -> bool {
    classify_spelling(method, path, None)
        .is_some_and(|capability| capability.provider() == Provider::Gemini)
}

/// Returns whether `path` is unambiguous. Routes that do not use [`classify`]
/// check this themselves.
pub fn is_forwardable_path(path: &str) -> bool {
    is_plain_path(path) || (survives_url(path) && !has_relative_segment(path))
}

/// Whether one scan proves `path` unambiguous: URL building keeps each of its
/// bytes, nothing in it is encoded, and no segment is relative. Other paths need
/// the full check.
fn is_plain_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    // Length of the current segment while it holds only dots.
    let mut dots = Some(0_usize);
    for byte in rest.bytes() {
        match byte {
            b'/' if matches!(dots, Some(1 | 2)) => return false,
            b'/' => dots = Some(0),
            b'.' => dots = dots.map(|count| count + 1),
            b'"' | b'#' | b'%' | b'<' | b'>' | b'?' | b'\\' | b'^' | b'`' | b'{' | b'}' => {
                return false;
            }
            b'!'..=b'~' => dots = None,
            _ => return false,
        }
    }
    !matches!(dots, Some(1 | 2))
}

/// Returns whether a path relative to the `/xai` scope supports this method.
pub fn is_xai_http_route(method: &Method, path: &str) -> bool {
    classify(method, path, Some(Provider::Xai)).is_some()
}

#[cfg(test)]
#[test]
fn muse_scope_classifies_only_muse_operations() {
    use ProviderCapability as C;
    let routes = [
        (Method::POST, "/v1/messages", C::MuseMessages),
        (
            Method::POST,
            "/v1/messages/count_tokens",
            C::MuseCountTokens,
        ),
        (Method::POST, "/v1/responses", C::MuseResponses),
        (
            Method::POST,
            "/v1/responses/input_tokens",
            C::MuseResponsesInputTokens,
        ),
        (Method::GET, "/v1/responses/resp_1", C::MuseStoredResponse),
        (
            Method::DELETE,
            "/v1/responses/resp_1",
            C::MuseStoredResponse,
        ),
        (
            Method::POST,
            "/v1/responses/resp_1/cancel",
            C::MuseStoredResponse,
        ),
        (Method::POST, "/v1/chat/completions", C::MuseChatCompletions),
        (Method::POST, "/v1/images/generations", C::MuseImages),
        (Method::POST, "/v1/images/edits", C::MuseImages),
        (Method::POST, "/v1/videos", C::MuseVideos),
        (Method::GET, "/v1/videos", C::MuseVideoResource),
        (Method::GET, "/v1/videos/video_1", C::MuseVideoResource),
        (
            Method::GET,
            "/v1/videos/video_1/content",
            C::MuseVideoResource,
        ),
        (Method::POST, "/v1/files", C::MuseFiles),
        (Method::GET, "/v1/files", C::MuseFiles),
        (Method::GET, "/v1/files/file-1", C::MuseFiles),
        (Method::DELETE, "/v1/files/file-1", C::MuseFiles),
        (Method::GET, "/v1/files/file-1/content", C::MuseFiles),
        (Method::GET, "/v1/containers", C::MuseContainers),
        (Method::GET, "/v1/containers/cntr_1", C::MuseContainers),
        (
            Method::GET,
            "/v1/containers/cntr_1/files",
            C::MuseContainers,
        ),
        (
            Method::POST,
            "/v1/containers/cntr_1/files",
            C::MuseContainers,
        ),
        (
            Method::GET,
            "/v1/containers/cntr_1/files/cfile_1",
            C::MuseContainers,
        ),
        (
            Method::DELETE,
            "/v1/containers/cntr_1/files/cfile_1",
            C::MuseContainers,
        ),
        (
            Method::GET,
            "/v1/containers/cntr_1/files/cfile_1/content",
            C::MuseContainers,
        ),
        (Method::GET, "/v1/models", C::MuseModels),
        (Method::GET, "/v1/models/muse-spark-1.3", C::MuseModels),
        (Method::GET, "/v1/status", C::MuseStatus),
        (Method::POST, "/v1/asr/transcribe", C::MuseTranscribe),
        (Method::POST, "/v1/3d/generation", C::Muse3dGeneration),
        (Method::GET, "/v1/3d", C::Muse3dJob),
        (Method::GET, "/v1/3d/job_1", C::Muse3dJob),
        (
            Method::GET,
            "/v1/3d/job_1/artifacts/art_1/content",
            C::Muse3dJob,
        ),
        (Method::GET, "/muse-code/models", C::MuseClientModels),
        (Method::POST, "/muse-code/search", C::MuseClientTools),
        (Method::POST, "/muse-code/browser_open", C::MuseClientTools),
    ];
    for (method, path, expected) in &routes {
        let capability = classify(method, path, Some(Provider::Muse));
        assert_eq!(capability, Some(*expected), "{method} {path}");
        assert_eq!(expected.provider(), Provider::Muse);
    }
    for method in [
        Method::GET,
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::HEAD,
    ] {
        for (_, path, _) in &routes {
            let listed = routes
                .iter()
                .any(|(allowed, route, _)| allowed == method && route == path);
            assert_eq!(
                classify(&method, path, Some(Provider::Muse)).is_some(),
                listed,
                "{method} {path}"
            );
        }
        for path in [
            "/",
            "/v1/responses/compact",
            "/v1/responses/resp_1/input_items",
            "/v1/complete",
            "/v1/embeddings",
            "/v1/videos/generations/extra",
            "/v1/files/..",
            "/v1/files//content",
            "/v1/3d/generation/job_1",
            "/v1/3d/job_1/content",
            "/v1/3d/job_1/artifacts/art_1",
            "/muse-code/key",
            "/muse-code/logout",
            "/api/oauth/usage",
            "/v1/oauth/token",
        ] {
            assert_eq!(
                classify(&method, path, Some(Provider::Muse)),
                None,
                "{method} {path}"
            );
        }
    }
    assert_eq!(classify(&Method::GET, "/muse-code/models", None), None);
    assert_eq!(
        classify(&Method::POST, "/v1/messages", None),
        Some(C::AnthropicMessages)
    );
    assert_eq!(
        classify(&Method::POST, "/v1/responses", None),
        Some(C::OpenaiResponses)
    );
}

#[cfg(test)]
#[test]
fn xai_scope_classifies_only_xai_native_operations() {
    use ProviderCapability as C;
    for (method, path, expected) in [
        (Method::POST, "/v1/responses", C::XaiResponses),
        (
            Method::POST,
            "/v1/responses/compact",
            C::XaiResponsesCompact,
        ),
        (Method::POST, "/v1/chat/completions", C::XaiChatCompletions),
        (Method::POST, "/v1/images/generations", C::XaiImages),
        (Method::POST, "/v1/images/edits", C::XaiImages),
        (Method::POST, "/v1/videos/generations", C::XaiVideos),
        (Method::GET, "/v1/videos/vid_123", C::XaiVideoPoll),
        (Method::POST, "/v1/tts", C::XaiTts),
        (Method::GET, "/v1/models", C::XaiModels),
        (
            Method::GET,
            "/v1/models/grok-4.20-0309-reasoning",
            C::XaiModels,
        ),
        (Method::GET, "/v1/models/grok-4.7", C::XaiModels),
        (
            Method::GET,
            "/v1/image-generation-models",
            C::XaiImageModels,
        ),
        (
            Method::GET,
            "/v1/image-generation-models/grok-imagine-image",
            C::XaiImageModels,
        ),
    ] {
        assert_eq!(classify(&method, path, Some(Provider::Xai)), Some(expected));
        assert_ne!(
            classify(&method, path, Some(Provider::Openai)),
            Some(expected)
        );
    }
    assert_eq!(
        classify(&Method::POST, "/v1/responses", None),
        Some(C::OpenaiResponses)
    );
    assert!(!is_xai_http_route(&Method::GET, "/v1/responses"));
    assert!(!is_xai_http_route(
        &Method::POST,
        "/v1/responses/input_tokens"
    ));
    assert!(!is_xai_http_route(&Method::POST, "/v1/images/variations"));
    assert!(!is_xai_http_route(&Method::GET, "/v1/images/img_1"));
    assert!(!is_xai_http_route(&Method::GET, "/v1/videos/generations"));
    assert!(!is_xai_http_route(&Method::GET, "/v1/videos/"));
    assert!(!is_xai_http_route(&Method::GET, "/v1/videos/vid_1/extra"));
    assert!(!is_xai_http_route(&Method::GET, "/v1/videos/.."));
    assert!(!is_xai_http_route(&Method::GET, "/v1/videos/vid@1"));
    assert!(!is_xai_http_route(&Method::POST, "/v1/videos/vid_1"));
    assert!(!is_xai_http_route(&Method::GET, "/v1/tts"));
    assert!(!is_xai_http_route(&Method::GET, "/v1/models/a/b"));
    assert!(!is_xai_http_route(&Method::GET, "/v1/models/"));
    assert!(!is_xai_http_route(&Method::GET, "/v1/models/grok@preview"));
    assert!(!is_xai_http_route(
        &Method::GET,
        "/v1/image-generation-models/a/b"
    ));
    assert!(!is_xai_http_route(
        &Method::GET,
        "/v1/image-generation-models/"
    ));
    assert!(!is_xai_http_route(
        &Method::GET,
        "/v1/image-generation-models/grok@preview"
    ));
    assert!(!is_xai_http_route(&Method::POST, "/v1/messages"));
}

fn openai_stored_or_account_owned(method: &Method, path: &str) -> bool {
    if !safe_openai_resource_path(path) || path == "/v1/responses" {
        return false;
    }
    if let Some(rest) = path.strip_prefix("/v1/responses/") {
        return match rest.split_once('/') {
            None => {
                !matches!(rest, "" | "input_tokens" | "compact")
                    && matches!(*method, Method::GET | Method::DELETE)
            }
            Some((id, "cancel")) => !id.is_empty() && method == Method::POST,
            Some((id, "input_items")) => !id.is_empty() && method == Method::GET,
            Some(_) => false,
        };
    }
    const ROOTS: &[&str] = &[
        "/v1/files",
        "/v1/uploads",
        "/v1/batches",
        "/v1/vector_stores",
        "/v1/conversations",
        "/v1/containers",
        "/v1/videos",
        "/v1/evals",
        "/v1/fine_tuning",
        "/v1/assistants",
        "/v1/threads",
        "/v1/skills",
        "/v1/chatkit",
        "/v1/audio/voices",
    ];
    if path == "/v1/chat/completions" {
        return method == Method::GET;
    }
    if let Some(rest) = path.strip_prefix("/v1/chat/completions/") {
        return match rest.split_once('/') {
            None => matches!(*method, Method::GET | Method::POST | Method::DELETE),
            Some((id, "messages")) => !id.is_empty() && method == Method::GET,
            Some(_) => false,
        };
    }
    ROOTS
        .iter()
        .any(|root| path == *root || path.starts_with(&format!("{root}/")))
}

fn model_catalog(path: &str, root: &str, reject_colon: bool) -> bool {
    path == root
        || path
            .strip_prefix(root)
            .and_then(|suffix| suffix.strip_prefix('/'))
            .is_some_and(|id| {
                !id.is_empty() && !id.contains('/') && (!reject_colon || !id.contains(':'))
            })
}

/// Returns whether a classified provider generation request body may be
/// forwarded. Provider-owned state (`previous_response_id`, `conversation`,
/// `store: true`, `cachedContent`, `thoughtSignature`, Anthropic
/// files/containers) is always forwarded unchanged, including malformed or
/// locally unhashable shapes: the provider, not cc-lb, classifies malformed
/// input. Affinity extraction may yield no key for such references, but the
/// supported operation is never refused here.
pub(crate) fn body_is_consistency_safe(capability: ProviderCapability, body: &Value) -> bool {
    capability != ProviderCapability::GeminiCachedContentsCreate
        || body
            .get("model")
            .and_then(Value::as_str)
            .is_some_and(gemini_cached_contents_model_supported)
}
/// Remove exactly one Gemini resource-model prefix from an internal identity.
///
/// The wire body and URL remain unchanged; this helper is only for provider
/// identity values used by routing, limits, pricing, and observability.
pub(crate) fn canonical_gemini_model_id(model: &str) -> &str {
    if model.starts_with("tunedModels/") || model.starts_with("models/tunedModels/") {
        return model;
    }
    model.strip_prefix("models/").unwrap_or(model)
}

#[cfg(test)]
mod canonical_model_tests {
    use super::canonical_gemini_model_id;

    #[test]
    fn strips_exactly_one_models_prefix() {
        assert_eq!(
            canonical_gemini_model_id("models/gemini-2.5-flash"),
            "gemini-2.5-flash"
        );
        assert_eq!(
            canonical_gemini_model_id("models/models/gemini-2.5-flash"),
            "models/gemini-2.5-flash"
        );
    }

    #[test]
    fn preserves_tuned_model_identities() {
        for model in ["tunedModels/custom", "models/tunedModels/custom"] {
            assert_eq!(canonical_gemini_model_id(model), model);
        }
    }

    #[test]
    fn tuned_marker_only_matches_as_leading_resource_segment() {
        assert_eq!(
            canonical_gemini_model_id("models/gemini/tunedModels/custom"),
            "gemini/tunedModels/custom"
        );
        assert_eq!(
            canonical_gemini_model_id("models/tunedModels/custom/versions/1"),
            "models/tunedModels/custom/versions/1"
        );
    }

    #[test]
    fn preserves_non_resource_gemini_identities() {
        for model in [
            "gemini-2.5-flash",
            "tunedModels/custom",
            "publishers/google/models/gemini-2.5-flash",
        ] {
            assert_eq!(canonical_gemini_model_id(model), model);
        }
    }
}

/// The model's own name, without any resource prefix.
pub(crate) fn gemini_model_family(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

/// Speech synthesis, transcription, translation and Live models whose model cards rule
/// out context caching. Gemini Live 1 caches its own session, but not HTTP requests.
pub(crate) fn gemini_context_caching_unsupported(model: &str) -> bool {
    let mut words = gemini_model_family(model).split('-');
    words
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("gemini"))
        && words.any(|word| {
            ["tts", "transcribe", "translate", "live"]
                .iter()
                .any(|kind| word.eq_ignore_ascii_case(kind))
        })
}

fn gemini_cached_contents_model_supported(model: &str) -> bool {
    let Some(model) = model.strip_prefix("models/") else {
        return false;
    };
    if gemini_context_caching_unsupported(model) {
        return false;
    }
    if let Some(suffix) = model.strip_prefix("gemini-2.5-") {
        return !suffix.is_empty() && !suffix.contains('/');
    }
    model == "gemini-3"
        || model.strip_prefix("gemini-3").is_some_and(|suffix| {
            suffix.starts_with(['.', '-']) && suffix.len() > 1 && !suffix.contains('/')
        })
}

/// Whether an upstream URL holds `path` apart from percent-encoding.
fn survives_url(path: &str) -> bool {
    let Ok(mut url) = url::Url::parse("http://upstream") else {
        return false;
    };
    url.set_path(path);
    percent_decode_str(url.path()).eq(percent_decode_str(path))
}

/// Whether the decoded `path` has a relative segment. Encoded separators alone
/// are valid in model names.
fn has_relative_segment(path: &str) -> bool {
    let once = percent_decode_str(path).collect::<Vec<u8>>();
    let twice = percent_decode(&once).collect::<Vec<u8>>();
    twice
        .split(|byte| matches!(byte, b'/' | b'\\'))
        .any(|segment| matches!(segment, b"." | b".."))
}

/// Strips the Gemini API model collection prefix. The public API serves model
/// actions under both the stable `v1` and the `v1beta` version; current Google
/// Gen AI SDKs default to `v1`.
fn gemini_model_path(path: &str) -> Option<&str> {
    path.strip_prefix("/v1beta/models/")
        .or_else(|| path.strip_prefix("/v1/models/"))
}

fn gemini_action(path: &str, action: &str) -> bool {
    gemini_model_path(path)
        .and_then(|model_path| model_path.rsplit_once(':'))
        .is_some_and(|(model, suffix)| {
            !model.is_empty() && !model.contains(['/', ':']) && suffix == action
        })
}

fn legacy_gemini_action(path: &str, action: &str) -> bool {
    gemini_model_path(path)
        .and_then(|model_path| model_path.rsplit_once(':'))
        .is_some_and(|(model, suffix)| !model.is_empty() && suffix == action)
}

#[cfg(test)]
mod tests {
    use super::{
        ProviderCapability, body_is_consistency_safe, classify, has_relative_segment,
        is_forwardable_path, is_plain_path, is_unscoped_gemini_http_route, survives_url,
    };
    use http::Method;
    use serde_json::json;

    #[test]
    fn plain_paths_pass_the_full_check() {
        let full = |path: &str| survives_url(path) && !has_relative_segment(path);
        let mut plain = 0;
        let mut check = |path: &str| {
            assert!(!is_plain_path(path) || full(path), "{path:?}");
            assert_eq!(is_forwardable_path(path), full(path), "{path:?}");
            plain += usize::from(is_plain_path(path));
        };
        // Every ASCII character and some others, in each position of a segment.
        for character in (0..=0x7f_u8).map(char::from).chain(['\u{e9}', '\u{2028}']) {
            for (before, after) in [
                ("/", ""),
                ("/a", "b"),
                ("/.", ""),
                ("/a/", "/b"),
                ("", "/a"),
            ] {
                check(&format!("{before}{character}{after}"));
            }
        }
        // Every sequence of up to five of the parts that can form a relative segment.
        let parts = ["/", ".", "a", "\\", "%2e", "%2F", "%252e", "\t"];
        let mut paths = vec![String::new()];
        for _ in 0..5 {
            paths = paths
                .iter()
                .flat_map(|path| parts.iter().map(move |part| format!("{path}{part}")))
                .collect();
            for path in &paths {
                check(path);
                check(&format!("/{path}"));
            }
        }
        assert!(plain > 0);

        for path in [
            "/v1/messages",
            "/v1/models/ft:gpt-4.1:org::id",
            "/v1/models/...",
            "/v1/models/claude..x",
            "/v1beta/models/team/group/model.v1:streamGenerateContent",
        ] {
            assert!(is_plain_path(path), "{path}");
        }
    }

    #[test]
    fn ambiguous_paths_have_no_capability() {
        use cc_lb_domain::Provider;
        for (method, path, scope) in [
            (Method::GET, r"/v1/models/..\files", Provider::Anthropic),
            (Method::GET, "/v1/models/%2e%2E", Provider::Openai),
            (Method::GET, "/v1/models/..%2Ffiles", Provider::Openai),
            (
                Method::GET,
                "/v1/models/%252e%252e%255cfiles",
                Provider::Openai,
            ),
            (Method::GET, r"/v1beta/models/x\y", Provider::Gemini),
            (
                Method::POST,
                "/v1beta/models/a/.%2e/b:generateContent",
                Provider::Gemini,
            ),
        ] {
            assert_eq!(classify(&method, path, Some(scope)), None, "{path}");
        }
        for path in [
            "/v1beta/models/team/group/m:generateContent",
            "/v1beta/models/team%2Fm:generateContent",
            "/v1beta/models/team%252F...%5Cm..x:generateContent",
            "/v1beta/models/..m:generateContent",
            "/v1beta/models/\u{e9}:generateContent",
        ] {
            assert!(classify(&Method::POST, path, None).is_some(), "{path}");
        }
    }

    #[test]
    fn unscoped_gemini_http_route_table() {
        for (method, path, expected) in [
            (
                Method::POST,
                "/v1beta/models/gemini-2.5-flash:generateContent",
                true,
            ),
            (
                Method::POST,
                "/v1beta/models/gemini-2.5-flash:streamGenerateContent",
                true,
            ),
            (
                Method::POST,
                "/v1beta/models/gemini-2.5-flash:countTokens",
                true,
            ),
            (
                Method::POST,
                "/v1/models/gemini-2.5-flash:generateContent",
                true,
            ),
            (
                Method::POST,
                "/v1/models/gemini-2.5-flash:streamGenerateContent",
                true,
            ),
            (
                Method::POST,
                "/v1/models/gemini-2.5-flash:countTokens",
                true,
            ),
            (
                Method::GET,
                "/v1/models/gemini-2.5-flash:generateContent",
                false,
            ),
            (Method::GET, "/v1beta/models", false),
            (Method::POST, "/v1beta/cachedContents", false),
            (
                Method::POST,
                "/v1beta/models/text-embedding-004:embedContent",
                false,
            ),
            (Method::POST, "/v1/messages", false),
            (Method::POST, "/v1/responses", false),
            (Method::GET, "/v1/responses", false),
        ] {
            assert_eq!(
                is_unscoped_gemini_http_route(&method, path),
                expected,
                "{method} {path}"
            );
        }
    }
    #[test]
    fn qa_aff_1_get_cached_content_is_not_create_capability() {
        assert_eq!(
            classify(
                &Method::GET,
                "/v1beta/cachedContents/cached-1",
                Some(cc_lb_domain::Provider::Gemini),
            ),
            None
        );
    }

    #[test]
    fn legacy_operations_require_matching_scope_when_present() {
        use cc_lb_domain::Provider;
        for (path, capability) in [
            ("/v1/messages", ProviderCapability::AnthropicMessages),
            (
                "/v1/messages/count_tokens",
                ProviderCapability::AnthropicCountTokens,
            ),
            ("/v1/responses", ProviderCapability::OpenaiResponses),
            (
                "/v1beta/models/gemini-2.5-pro:generateContent",
                ProviderCapability::GeminiGenerateContent,
            ),
            (
                "/v1beta/models/gemini-2.5-pro:streamGenerateContent",
                ProviderCapability::GeminiGenerateContent,
            ),
            (
                "/v1beta/models/gemini-2.5-pro:countTokens",
                ProviderCapability::GeminiCountTokens,
            ),
            (
                "/v1/models/gemini-2.5-pro:generateContent",
                ProviderCapability::GeminiGenerateContent,
            ),
            (
                "/v1/models/gemini-2.5-pro:streamGenerateContent",
                ProviderCapability::GeminiGenerateContent,
            ),
            (
                "/v1/models/gemini-2.5-pro:countTokens",
                ProviderCapability::GeminiCountTokens,
            ),
        ] {
            assert_eq!(
                classify(&Method::POST, path, None),
                Some(capability),
                "{path}"
            );
            for provider in [Provider::Anthropic, Provider::Openai, Provider::Gemini] {
                assert_eq!(
                    classify(&Method::POST, path, Some(provider)),
                    (provider == capability.provider()).then_some(capability),
                    "{provider:?} {path}"
                );
            }
            assert_eq!(classify(&Method::GET, path, None), None, "{path}");
        }
    }

    #[test]
    fn a_stored_interaction_can_be_read_deleted_and_cancelled() {
        for (method, path) in [
            (Method::GET, "/v1beta/interactions/v1_a-B"),
            (Method::GET, "/v1/interactions/v1_a-B"),
            (Method::DELETE, "/v1/interactions/v1_a-B"),
            (Method::POST, "/v1beta/interactions/v1_a-B/cancel"),
        ] {
            assert_eq!(
                classify(&method, path, Some(cc_lb_domain::Provider::Gemini)),
                Some(super::ProviderCapability::GeminiInteractionResource),
                "{method} {path}"
            );
            assert_eq!(super::gemini_interaction_id(path), Some("v1_a-B"));
            for scope in [None, Some(cc_lb_domain::Provider::Openai)] {
                assert_eq!(classify(&method, path, scope), None, "{scope:?} {path}");
            }
        }
    }

    #[test]
    fn other_interaction_operations_are_refused_with_their_error_envelope() {
        for (method, path) in [
            (Method::GET, "/v1beta/interactions"),
            (Method::GET, "/v1beta/interactions/"),
            (Method::DELETE, "/v1/interactions"),
            (Method::POST, "/v1beta/interactions/a"),
            (Method::PATCH, "/v1beta/interactions/a"),
            (Method::GET, "/v1beta/interactions/a/cancel"),
            (Method::POST, "/v1beta/interactions/a/cancel/b"),
            (Method::GET, "/v1beta/interactions/a/b"),
            (Method::GET, "/v1beta/interactions/.."),
            (Method::GET, "/v1beta/interactions/a%2Fb"),
        ] {
            assert_eq!(
                classify(&method, path, Some(cc_lb_domain::Provider::Gemini)),
                None,
                "{method} {path}"
            );
            assert!(super::is_gemini_interactions_path(path), "{path}");
        }
        for path in ["/v1beta/interactionsx", "/v1beta/models", "/interactions"] {
            assert!(!super::is_gemini_interactions_path(path), "{path}");
        }
    }

    #[test]
    fn only_background_and_agent_interactions_are_unsupported() {
        for body in [
            json!({"model": "m", "input": "hi", "background": false, "agent": null}),
            json!({"model": "m", "input": "agent", "store": false}),
        ] {
            let raw = body.to_string();
            assert_eq!(
                super::unsupported_interaction_message(&body, raw.as_bytes()),
                None
            );
        }
        for (body, field) in [
            (json!({"model": "m", "background": true}), "`background"),
            (json!({"agent": "deep-research"}), "`agent`"),
            (json!({"model": "m", "agent": {"name": "a"}}), "`agent`"),
        ] {
            let raw = body.to_string();
            let message =
                super::unsupported_interaction_message(&body, raw.as_bytes()).expect("refused");
            assert!(message.starts_with(field), "{message}");
        }
    }

    #[test]
    fn new_operations_are_scoped_and_method_specific() {
        use ProviderCapability as C;
        use cc_lb_domain::Provider;
        for (method, path, capability) in [
            (Method::GET, "/v1/models", C::AnthropicModels),
            (Method::GET, "/v1/models/claude", C::AnthropicModels),
            (Method::POST, "/v1/complete", C::AnthropicComplete),
            (
                Method::POST,
                "/v1/responses/input_tokens",
                C::OpenaiResponsesInputTokens,
            ),
            (
                Method::POST,
                "/v1/responses/compact",
                C::OpenaiResponsesCompact,
            ),
            (
                Method::POST,
                "/v1/chat/completions",
                C::OpenaiChatCompletions,
            ),
            (Method::POST, "/v1/completions", C::OpenaiCompletions),
            (Method::POST, "/v1/embeddings", C::OpenaiEmbeddings),
            (Method::POST, "/v1/moderations", C::OpenaiModerations),
            (Method::POST, "/v1/audio/speech", C::OpenaiAudio),
            (
                Method::POST,
                "/v1/audio/transcriptions",
                C::OpenaiAudioTranscriptions,
            ),
            (Method::POST, "/v1/audio/translations", C::OpenaiAudio),
            (Method::POST, "/v1/images/generations", C::OpenaiImages),
            (Method::POST, "/v1/images/edits", C::OpenaiImages),
            (Method::POST, "/v1/images/variations", C::OpenaiImages),
            (Method::GET, "/v1/models", C::OpenaiModels),
            (Method::GET, "/v1/models/gpt", C::OpenaiModels),
            (Method::POST, "/v1/alpha/search", C::OpenaiCodexAuxiliary),
            (
                Method::POST,
                "/v1beta/cachedContents",
                C::GeminiCachedContentsCreate,
            ),
            (Method::POST, "/v1beta/interactions", C::GeminiInteractions),
            (Method::POST, "/v1/interactions", C::GeminiInteractions),
            (
                Method::POST,
                "/v1beta/models/gemini:embedContent",
                C::GeminiEmbedContent,
            ),
            (
                Method::POST,
                "/v1beta/models/gemini:batchEmbedContents",
                C::GeminiEmbedContent,
            ),
            (
                Method::POST,
                "/v1beta/models/imagen:predict",
                C::GeminiPredict,
            ),
            (Method::GET, "/v1beta/models", C::GeminiModels),
            (Method::GET, "/v1beta/models/gemini", C::GeminiModels),
            (Method::GET, "/v1/models", C::GeminiModels),
            (Method::GET, "/v1/models/gemini", C::GeminiModels),
            (
                Method::POST,
                "/v1beta/openai/chat/completions",
                C::GeminiOpenaiChatCompletions,
            ),
            (
                Method::POST,
                "/v1beta/openai/embeddings",
                C::GeminiOpenaiEmbeddings,
            ),
            (
                Method::POST,
                "/v1beta/openai/images/generations",
                C::GeminiOpenaiImages,
            ),
            (Method::GET, "/v1beta/openai/models", C::GeminiOpenaiModels),
            (
                Method::GET,
                "/v1beta/openai/models/gemini",
                C::GeminiOpenaiModels,
            ),
        ] {
            assert_eq!(
                classify(&method, path, None),
                None,
                "unscoped {method} {path}"
            );
            assert_eq!(
                classify(&method, path, Some(capability.provider())),
                Some(capability),
                "{method} {path}"
            );
            for provider in [Provider::Anthropic, Provider::Openai, Provider::Gemini] {
                if provider != capability.provider()
                    && !(method == Method::GET && path.starts_with("/v1/models"))
                {
                    assert_eq!(
                        classify(&method, path, Some(provider)),
                        None,
                        "{provider:?} {path}"
                    );
                }
            }
            assert_eq!(
                classify(&Method::DELETE, path, Some(capability.provider())),
                None,
                "DELETE {path}"
            );
        }
    }

    #[test]
    fn model_catalog_colon_rules_follow_provider_syntax() {
        use ProviderCapability as C;
        use cc_lb_domain::Provider;

        assert_eq!(
            classify(
                &Method::GET,
                "/v1/models/ft:gpt-4o-mini:org::abc",
                Some(Provider::Openai),
            ),
            Some(C::OpenaiModels)
        );
        assert_eq!(
            classify(
                &Method::GET,
                "/v1/models/claude-3-7-sonnet:custom",
                Some(Provider::Anthropic),
            ),
            Some(C::AnthropicModels)
        );
        for path in [
            "/v1beta/models/gemini-2.5-pro:custom",
            "/v1/models/gemini-2.5-pro:custom",
            "/v1beta/openai/models/gemini-2.5-pro:custom",
        ] {
            assert_eq!(
                classify(&Method::GET, path, Some(Provider::Gemini)),
                None,
                "{path}"
            );
        }
    }

    #[test]
    fn openai_account_owned_and_stored_response_operations_are_classified() {
        use ProviderCapability as C;
        use cc_lb_domain::Provider;
        for (method, path, expected) in [
            (Method::POST, "/v1/files", C::OpenaiAccountOwned),
            (
                Method::GET,
                "/v1/files/file_1/content",
                C::OpenaiAccountOwned,
            ),
            (
                Method::GET,
                "/v1/videos/vid_1/content",
                C::OpenaiAccountOwned,
            ),
            (Method::POST, "/v1/uploads", C::OpenaiAccountOwned),
            (Method::POST, "/v1/batches", C::OpenaiAccountOwned),
            (Method::POST, "/v1/vector_stores", C::OpenaiAccountOwned),
            (Method::POST, "/v1/conversations", C::OpenaiAccountOwned),
            (Method::POST, "/v1/containers", C::OpenaiAccountOwned),
            (Method::POST, "/v1/videos", C::OpenaiAccountOwned),
            (Method::GET, "/v1/audio/voices", C::OpenaiAccountOwned),
            (
                Method::GET,
                "/v1/chat/completions/chat_1",
                C::OpenaiAccountOwned,
            ),
            (
                Method::DELETE,
                "/v1/chat/completions/chat_1",
                C::OpenaiAccountOwned,
            ),
            (Method::GET, "/v1/responses/resp_1", C::OpenaiStoredResponse),
            (
                Method::DELETE,
                "/v1/responses/resp_1",
                C::OpenaiStoredResponse,
            ),
            (
                Method::POST,
                "/v1/responses/resp_1/cancel",
                C::OpenaiStoredResponse,
            ),
            (
                Method::GET,
                "/v1/responses/resp_1/input_items",
                C::OpenaiStoredResponse,
            ),
        ] {
            assert_eq!(
                classify(&method, path, Some(Provider::Openai)),
                Some(expected),
                "{method} {path}"
            );
            for provider in [Provider::Anthropic, Provider::Gemini] {
                assert_eq!(
                    classify(&method, path, Some(provider)),
                    None,
                    "{provider:?} {path}"
                );
            }
        }
    }

    #[test]
    fn rejects_account_bound_unknown_and_malformed_operations() {
        use cc_lb_domain::Provider;
        for (provider, method, path) in [
            (Provider::Anthropic, Method::POST, "/v1/files"),
            (Provider::Anthropic, Method::POST, "/v1/messages/batches"),
            (Provider::Anthropic, Method::GET, "/v1/skills"),
            (Provider::Anthropic, Method::GET, "/v1/agents"),
            (Provider::Anthropic, Method::GET, "/v1/sessions"),
            (
                Provider::Openai,
                Method::POST,
                "/v1/realtime/client_secrets",
            ),
            (
                Provider::Openai,
                Method::DELETE,
                "/v1/responses/input_tokens",
            ),
            (Provider::Openai, Method::GET, "/v1/responses/compact"),
            (Provider::Openai, Method::GET, "/v1/responses/"),
            (Provider::Openai, Method::POST, "/v1/responses/resp_1"),
            (
                Provider::Openai,
                Method::POST,
                "/v1/responses/resp_1/unknown",
            ),
            (Provider::Openai, Method::GET, "/v1/responses/resp_1/cancel"),
            (Provider::Gemini, Method::POST, "/upload/v1beta/files"),
            (Provider::Gemini, Method::GET, "/v1beta/files"),
            (Provider::Gemini, Method::GET, "/download/v1beta/files/file"),
            (Provider::Gemini, Method::POST, "/v1beta/batches"),
            (Provider::Gemini, Method::GET, "/v1beta/operations/id"),
            (
                Provider::Gemini,
                Method::POST,
                "/v1beta/models/veo:predictLongRunning",
            ),
            (Provider::Gemini, Method::POST, "/v1beta/fileSearchStores"),
            (Provider::Gemini, Method::GET, "/v1beta/interactions"),
            (Provider::Gemini, Method::POST, "/v1beta/agents"),
            (Provider::Gemini, Method::POST, "/v1beta/auth_tokens"),
            (Provider::Gemini, Method::POST, "/v1beta/openai/files"),
            (Provider::Gemini, Method::POST, "/v1beta/openai/batches"),
            (Provider::Gemini, Method::POST, "/v1internal:loadCodeAssist"),
            (Provider::Gemini, Method::POST, "/v1internal:onboardUser"),
            (
                Provider::Gemini,
                Method::POST,
                "/v1internal:retrieveUserQuotaSummary",
            ),
            (
                Provider::Gemini,
                Method::POST,
                "/v1internal:listExperiments",
            ),
            (
                Provider::Gemini,
                Method::POST,
                "/v1beta/models/:generateContent",
            ),
            (Provider::Gemini, Method::POST, "/v1beta/models/a/b:predict"),
            (
                Provider::Gemini,
                Method::POST,
                "/v1beta/models/gemini:unknown",
            ),
            (Provider::Openai, Method::GET, "/v1/models/gpt/nested"),
        ] {
            assert_eq!(
                classify(&method, path, Some(provider)),
                None,
                "{method} {path}"
            );
            assert_eq!(
                classify(&method, path, None),
                None,
                "unscoped {method} {path}"
            );
        }
    }

    #[test]
    fn forwards_openai_state_including_malformed_references() {
        for body in [
            json!({"previous_response_id": "resp_123"}),
            json!({"conversation": "conv_123"}),
            json!({"conversation": {"id": "conv_123"}}),
            json!({"store": true}),
            json!({"previous_response_id": null, "conversation": null, "store": false}),
            json!({"previous_response_id": 7}),
            json!({"previous_response_id": ""}),
            json!({"conversation": {"name": "conv"}}),
            json!({"conversation": ["conv_123"]}),
        ] {
            assert!(
                body_is_consistency_safe(ProviderCapability::OpenaiResponses, &body),
                "{body}"
            );
        }
    }

    #[test]
    fn forwards_gemini_and_anthropic_state_without_recursive_rejection() {
        for (capability, body) in [
            (
                ProviderCapability::GeminiGenerateContent,
                json!({"cachedContent": "cachedContents/abc"}),
            ),
            (
                ProviderCapability::GeminiGenerateContent,
                json!({"contents": [{"parts": [{"thoughtSignature": "sig", "metadata": {"cachedContent": 1}}]}]}),
            ),
            (
                ProviderCapability::AnthropicMessages,
                json!({"messages": [{"content": [{"type": "document", "source": {"type": "file", "file_id": "file_123"}}]}]}),
            ),
            (
                ProviderCapability::AnthropicMessages,
                json!({"container": "container_123"}),
            ),
            (
                ProviderCapability::AnthropicMessages,
                json!({"container": {"id": "container_123", "skills": []}}),
            ),
            (
                ProviderCapability::AnthropicMessages,
                json!({"container": {"skills": [{"type": "anthropic", "skill_id": "pptx"}]}}),
            ),
        ] {
            assert!(body_is_consistency_safe(capability, &body), "{body}");
        }
        for (capability, body) in [
            (
                ProviderCapability::GeminiGenerateContent,
                json!({"cachedContent": {"name": "cachedContents/abc"}}),
            ),
            (
                ProviderCapability::GeminiGenerateContent,
                json!({"cachedContent": ""}),
            ),
            (
                ProviderCapability::AnthropicMessages,
                json!({"container": {"id": 1}}),
            ),
            (
                ProviderCapability::AnthropicMessages,
                json!({"container": 7}),
            ),
            (
                ProviderCapability::AnthropicMessages,
                json!("not an object"),
            ),
        ] {
            assert!(
                body_is_consistency_safe(capability, &body),
                "malformed provider state must be forwarded: {body}"
            );
        }
    }

    #[test]
    fn allows_transcripts_tools_and_provider_safe_generation_options() {
        assert!(body_is_consistency_safe(
            ProviderCapability::AnthropicMessages,
            &json!({"messages": [{"role": "user", "content": "full transcript"}], "tools": [{"name": "lookup"}]})
        ));
        assert!(body_is_consistency_safe(
            ProviderCapability::OpenaiResponses,
            &json!({
                "input": [{"type": "function_call", "name": "lookup"}],
                "prompt_cache_key": "cache-key",
                "store": false,
                "previous_response_id": null
            })
        ));
        assert!(body_is_consistency_safe(
            ProviderCapability::GeminiGenerateContent,
            &json!({"contents": [{"parts": [{"text": "hello"}]}], "generationConfig": {"temperature": 0.2}, "systemInstruction": {"parts": [{"text": "be concise"}]}})
        ));
    }
    #[test]
    fn cached_contents_accepts_only_supported_gemini_model_families() {
        for model in [
            "models/gemini-2.5-flash",
            "models/gemini-2.5-pro",
            "models/gemini-3",
            "models/gemini-3.1-pro",
            "models/gemini-3-flash",
        ] {
            assert!(body_is_consistency_safe(
                ProviderCapability::GeminiCachedContentsCreate,
                &json!({"model": model}),
            ));
        }
        for model in [
            "gemini-2.5-flash",
            "models/gemini-4-pro",
            "models/claude-3",
            "models/gemini-2.5-flash/nested",
            "models/gemini-3x",
            "models/gemini-3.8-flash-tts",
            "models/gemini-2.5-pro-preview-tts",
            "models/gemini-3.5-transcribe",
            "models/gemini-3.8-live",
            "models/gemini-3.5-live-translate-preview",
        ] {
            assert!(!body_is_consistency_safe(
                ProviderCapability::GeminiCachedContentsCreate,
                &json!({"model": model}),
            ));
        }
    }

    #[test]
    fn wire_family_and_compaction_flags_cover_capabilities() {
        use super::{ProviderCapability as C, WireFamily};
        assert_eq!(C::AnthropicMessages.wire(), WireFamily::AnthropicMessages);
        assert_eq!(C::AnthropicComplete.wire(), WireFamily::AnthropicLegacy);
        assert_eq!(C::OpenaiResponses.wire(), WireFamily::Responses);
        assert_eq!(C::OpenaiResponsesCompact.wire(), WireFamily::Responses);
        assert_eq!(C::XaiResponses.wire(), WireFamily::Responses);
        assert_eq!(C::XaiResponsesCompact.wire(), WireFamily::Responses);
        assert_eq!(C::OpenaiChatCompletions.wire(), WireFamily::ChatCompletions);
        assert_eq!(C::XaiChatCompletions.wire(), WireFamily::ChatCompletions);
        assert_eq!(
            C::GeminiOpenaiChatCompletions.wire(),
            WireFamily::ChatCompletions
        );
        assert!(C::OpenaiChatCompletions.is_chat_completions_wire());
        assert!(C::XaiChatCompletions.is_chat_completions_wire());
        assert!(!C::GeminiOpenaiChatCompletions.is_chat_completions_wire());
        assert_eq!(C::GeminiGenerateContent.wire(), WireFamily::GeminiNative);
        assert!(C::OpenaiResponsesCompact.is_compaction());
        assert!(C::XaiResponsesCompact.is_compaction());
        assert!(!C::XaiResponses.is_compaction());
        assert!(!C::OpenaiResponses.is_compaction());
    }
}
