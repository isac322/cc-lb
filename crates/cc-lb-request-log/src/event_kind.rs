use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Endpoint-level classification of a persisted request event.
///
/// New rows are classified at the earliest request boundary from the ingress
/// path (see [`RequestEventKind::from_path`]); scheduler-driven cache
/// keepalive writes classify as [`Self::Renewal`] directly. Rows persisted
/// before this field existed carry no classification and read back as
/// `None`, which filter predicates resolve to [`Self::Unclassified`] via
/// [`RequestEventKind::effective`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestEventKind {
    /// `POST /v1/messages` exactly.
    Messages,
    /// Anthropic token counting and OpenAI Responses input-token counting.
    CountTokens,
    /// OpenAI Responses generation, compaction, and Realtime WebSockets.
    OpenaiResponses,
    /// Gemini `generateContent`, `streamGenerateContent`, and Live WebSockets.
    GeminiGenerateContent,
    /// Gemini `countTokens` model action.
    GeminiCountTokens,
    /// Chat-completion operations, including Gemini's OpenAI-compatible API.
    ChatCompletions,
    /// Legacy text completions (Anthropic or OpenAI).
    Completions,
    /// Embeddings, including native Gemini model actions.
    Embeddings,
    /// OpenAI moderation requests.
    Moderations,
    /// Audio generation and transcription, and Muse voice WebSockets.
    Audio,
    /// Stateless image generation, editing, and variation operations.
    Images,
    /// Codex search and memory summarization.
    CodexAuxiliary,
    /// Gemini synchronous prediction.
    GeminiPredict,
    /// `/v1/models` and `/v1/models/{id}`.
    Models,
    /// `/v1/files`, `/v1/files/{id}`, and `/v1/files/{id}/content`.
    Files,
    /// Any other classified ingress path (wildcard passthrough routes).
    Other,
    /// Scheduler cache-keepalive renewal; authoritative via `source_kind`.
    Renewal,
    /// No endpoint metadata was recorded (historical rows).
    Unclassified,
}

impl RequestEventKind {
    pub const ALL: [Self; 18] = [
        Self::Messages,
        Self::CountTokens,
        Self::OpenaiResponses,
        Self::GeminiGenerateContent,
        Self::GeminiCountTokens,
        Self::ChatCompletions,
        Self::Completions,
        Self::Embeddings,
        Self::Moderations,
        Self::Audio,
        Self::Images,
        Self::CodexAuxiliary,
        Self::GeminiPredict,
        Self::Models,
        Self::Files,
        Self::Other,
        Self::Renewal,
        Self::Unclassified,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Messages => "messages",
            Self::CountTokens => "count_tokens",
            Self::OpenaiResponses => "openai_responses",
            Self::GeminiGenerateContent => "gemini_generate_content",
            Self::GeminiCountTokens => "gemini_count_tokens",
            Self::ChatCompletions => "chat_completions",
            Self::Completions => "completions",
            Self::Embeddings => "embeddings",
            Self::Moderations => "moderations",
            Self::Audio => "audio",
            Self::Images => "images",
            Self::CodexAuxiliary => "codex_auxiliary",
            Self::GeminiPredict => "gemini_predict",
            Self::Models => "models",
            Self::Files => "files",
            Self::Other => "other",
            Self::Renewal => "renewal",
            Self::Unclassified => "unclassified",
        }
    }

    /// Classify endpoint families without model ids or other high-cardinality
    /// values. Provider prefixes are normalized to the engine's canonical path.
    pub fn from_path(path: &str) -> Self {
        let path = ["/anthropic", "/openai", "/gemini", "/xai", "/muse"]
            .iter()
            .find_map(|prefix| {
                path.strip_prefix(prefix)
                    .filter(|rest| rest.starts_with('/'))
            })
            .unwrap_or(path);
        match path {
            "/v1/messages" => Self::Messages,
            "/v1/messages/count_tokens" | "/v1/responses/input_tokens" => Self::CountTokens,
            "/v1/responses" | "/v1/responses/compact" | "/v1/realtime" | "/v1/live" => {
                Self::OpenaiResponses
            }
            p if p.starts_with("/v1/live/") => Self::OpenaiResponses,
            "/v1/realtime/calls" => Self::Other,
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
            | "/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent"
            | "/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent" => {
                Self::GeminiGenerateContent
            }
            "/v1/chat/completions" | "/v1beta/openai/chat/completions" => Self::ChatCompletions,
            "/v1/complete" | "/v1/completions" => Self::Completions,
            "/v1/embeddings" | "/v1beta/openai/embeddings" => Self::Embeddings,
            "/v1/moderations" => Self::Moderations,
            "/v1/audio/speech"
            | "/v1/audio/transcriptions"
            | "/v1/audio/translations"
            | "/v1/tts"
            | "/v1/asr/transcribe"
            | "/v1/asr/realtime"
            | "/v1/voice/realtime" => Self::Audio,
            "/v1/images/generations"
            | "/v1/images/edits"
            | "/v1/images/variations"
            | "/v1beta/openai/images/generations" => Self::Images,
            "/v1/alpha/search" => Self::CodexAuxiliary,
            // Operations on a stored interaction stay `Other`: they generate nothing.
            "/v1beta/interactions" | "/v1/interactions" => Self::GeminiGenerateContent,
            p if p == "/v1beta/models"
                || p.starts_with("/v1beta/models/") && !p.contains(':')
                || p == "/v1beta/openai/models"
                || p.starts_with("/v1beta/openai/models/") =>
            {
                Self::Models
            }
            p if p.starts_with("/v1beta/models/") => p
                .strip_prefix("/v1beta/models/")
                .and_then(Self::gemini_model_action)
                .unwrap_or(Self::Other),
            // Gemini also serves model actions under the stable `v1` collection.
            // Other `/v1/models/{id}` paths (OpenAI fine-tune ids contain `:`)
            // stay model-catalog reads.
            p if p.starts_with("/v1/models/") => p
                .strip_prefix("/v1/models/")
                .and_then(Self::gemini_model_action)
                .unwrap_or(Self::Models),
            "/muse-code/models" => Self::Models,
            p if p == "/v1/models"
                || p == "/v1/image-generation-models"
                || p.starts_with("/v1/image-generation-models/") =>
            {
                Self::Models
            }
            p if p == "/v1/files" || p.starts_with("/v1/files/") => Self::Files,
            _ => Self::Other,
        }
    }

    /// Classifies `{model}:{action}` under a Gemini model collection; `None`
    /// when the model segment is malformed or the action is not a Gemini one.
    fn gemini_model_action(model_path: &str) -> Option<Self> {
        let (model, action) = model_path.rsplit_once(':')?;
        if model.is_empty() || model.contains('/') {
            return None;
        }
        match action {
            "generateContent" | "streamGenerateContent" => Some(Self::GeminiGenerateContent),
            "countTokens" => Some(Self::GeminiCountTokens),
            "embedContent" | "batchEmbedContents" => Some(Self::Embeddings),
            "predict" => Some(Self::GeminiPredict),
            _ => None,
        }
    }

    /// Resolve the effective kind for a row or event. `source_kind =
    /// "renewal"` is authoritative and takes precedence over any recorded
    /// `event_kind` (renewals replay `/v1/messages` but are not proxy
    /// traffic); otherwise the recorded `event_kind` wins, and a missing one
    /// resolves to [`Self::Unclassified`].
    pub fn effective(source_kind: Option<&str>, event_kind: Option<Self>) -> Self {
        if source_kind == Some("renewal") {
            return Self::Renewal;
        }
        event_kind.unwrap_or(Self::Unclassified)
    }
}

impl fmt::Display for RequestEventKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseRequestEventKindError(pub String);

impl fmt::Display for ParseRequestEventKindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown request event kind: {:?}", self.0)
    }
}

impl std::error::Error for ParseRequestEventKindError {}

impl FromStr for RequestEventKind {
    type Err = ParseRequestEventKindError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "messages" => Ok(Self::Messages),
            "count_tokens" => Ok(Self::CountTokens),
            "openai_responses" => Ok(Self::OpenaiResponses),
            "gemini_generate_content" => Ok(Self::GeminiGenerateContent),
            "gemini_count_tokens" => Ok(Self::GeminiCountTokens),
            "chat_completions" => Ok(Self::ChatCompletions),
            "completions" => Ok(Self::Completions),
            "embeddings" => Ok(Self::Embeddings),
            "moderations" => Ok(Self::Moderations),
            "audio" => Ok(Self::Audio),
            "images" => Ok(Self::Images),
            "codex_auxiliary" => Ok(Self::CodexAuxiliary),
            "gemini_predict" => Ok(Self::GeminiPredict),
            "models" => Ok(Self::Models),
            "files" => Ok(Self::Files),
            "other" => Ok(Self::Other),
            "renewal" => Ok(Self::Renewal),
            "unclassified" => Ok(Self::Unclassified),
            other => Err(ParseRequestEventKindError(other.to_owned())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RequestEventKind;

    #[test]
    fn from_path_matches_exact_messages_endpoints() {
        assert_eq!(
            RequestEventKind::from_path("/v1/messages"),
            RequestEventKind::Messages
        );
        assert_eq!(
            RequestEventKind::from_path("/v1/messages/count_tokens"),
            RequestEventKind::CountTokens
        );
        // Descendants of /v1/messages other than count_tokens are not
        // messages traffic.
        assert_eq!(
            RequestEventKind::from_path("/v1/messages/extra"),
            RequestEventKind::Other
        );
        assert_eq!(
            RequestEventKind::from_path("/v1/messages/"),
            RequestEventKind::Other
        );
    }

    #[test]
    fn from_path_matches_multi_provider_endpoints() {
        for (path, expected) in [
            ("/v1/responses", RequestEventKind::OpenaiResponses),
            ("/v1/realtime", RequestEventKind::OpenaiResponses),
            ("/v1/live", RequestEventKind::OpenaiResponses),
            ("/v1/live/rtc_123", RequestEventKind::OpenaiResponses),
            ("/openai/v1/live/rtc_123", RequestEventKind::OpenaiResponses),
            (
                "/gemini/v1beta/interactions",
                RequestEventKind::GeminiGenerateContent,
            ),
            ("/v1/interactions", RequestEventKind::GeminiGenerateContent),
            ("/v1beta/interactions/v1_abc", RequestEventKind::Other),
            (
                "/v1beta/interactions/v1_abc/cancel",
                RequestEventKind::Other,
            ),
            (
                "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
                RequestEventKind::GeminiGenerateContent,
            ),
            (
                "/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent",
                RequestEventKind::GeminiGenerateContent,
            ),
            (
                "/gemini/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent",
                RequestEventKind::GeminiGenerateContent,
            ),
            (
                "/v1beta/models/gemini-2.5-pro:generateContent",
                RequestEventKind::GeminiGenerateContent,
            ),
            (
                "/v1beta/models/gemini-2.5-pro:streamGenerateContent",
                RequestEventKind::GeminiGenerateContent,
            ),
            (
                "/v1beta/models/gemini-2.5-pro:countTokens",
                RequestEventKind::GeminiCountTokens,
            ),
            (
                "/gemini/v1/models/gemini-2.5-pro:generateContent",
                RequestEventKind::GeminiGenerateContent,
            ),
            (
                "/v1/models/gemini-2.5-pro:streamGenerateContent",
                RequestEventKind::GeminiGenerateContent,
            ),
            (
                "/gemini/v1/models/gemini-2.5-pro:countTokens",
                RequestEventKind::GeminiCountTokens,
            ),
            (
                "/openai/v1/models/ft:gpt-4o-mini:org::abc",
                RequestEventKind::Models,
            ),
            ("/gemini/v1/models/gemini-2.5-pro", RequestEventKind::Models),
        ] {
            assert_eq!(RequestEventKind::from_path(path), expected, "path {path:?}");
        }
    }

    #[test]
    fn new_endpoint_families_have_bounded_labels_with_or_without_prefix() {
        for (path, expected) in [
            ("/openai/v1/realtime", RequestEventKind::OpenaiResponses),
            (
                "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
                RequestEventKind::GeminiGenerateContent,
            ),
            (
                "/openai/v1/responses/compact",
                RequestEventKind::OpenaiResponses,
            ),
            (
                "/openai/v1/responses/input_tokens",
                RequestEventKind::CountTokens,
            ),
            (
                "/openai/v1/chat/completions",
                RequestEventKind::ChatCompletions,
            ),
            ("/anthropic/v1/complete", RequestEventKind::Completions),
            ("/openai/v1/embeddings", RequestEventKind::Embeddings),
            ("/openai/v1/moderations", RequestEventKind::Moderations),
            ("/openai/v1/audio/transcriptions", RequestEventKind::Audio),
            ("/openai/v1/images/edits", RequestEventKind::Images),
            ("/openai/v1/alpha/search", RequestEventKind::CodexAuxiliary),
            (
                "/gemini/v1beta/models/embed-model:embedContent",
                RequestEventKind::Embeddings,
            ),
            (
                "/gemini/v1beta/models/imagen:predict",
                RequestEventKind::GeminiPredict,
            ),
            ("/gemini/v1beta/models/gemini", RequestEventKind::Models),
            ("/gemini/v1beta/openai/models", RequestEventKind::Models),
            (
                "/gemini/v1beta/openai/chat/completions",
                RequestEventKind::ChatCompletions,
            ),
            (
                "/gemini/v1beta/openai/embeddings",
                RequestEventKind::Embeddings,
            ),
            (
                "/gemini/v1beta/openai/images/generations",
                RequestEventKind::Images,
            ),
        ] {
            assert_eq!(RequestEventKind::from_path(path), expected, "{path}");
            let canonical = &path[path[1..].find('/').expect("provider prefix") + 1..];
            assert_eq!(
                RequestEventKind::from_path(canonical),
                expected,
                "{canonical}"
            );
        }
    }

    #[test]
    fn from_path_matches_models_and_files_descendants() {
        assert_eq!(
            RequestEventKind::from_path("/v1/models"),
            RequestEventKind::Models
        );
        assert_eq!(
            RequestEventKind::from_path("/v1/models/claude-sonnet-4-5"),
            RequestEventKind::Models
        );
        assert_eq!(
            RequestEventKind::from_path("/v1/files"),
            RequestEventKind::Files
        );
        assert_eq!(
            RequestEventKind::from_path("/v1/files/file-abc/content"),
            RequestEventKind::Files
        );
    }

    #[test]
    fn from_path_rejects_prefix_lookalikes() {
        for path in [
            "/v1/modelsx",
            "/v1/models-extra",
            "/v1/filesx",
            "/v1/messagesx",
            "/v1/messages/count_tokens/extra",
            "/v1/responses/",
            "/v1/responses/extra",
            "/v1/responsesx",
            "/v1/realtime/",
            "/v1/realtime/extra",
            "/v1/realtimex",
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent/",
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent/extra",
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContents",
            "/ws/google.cloud.aiplatform.v1alpha.LlmBidiService/BidiGenerateContent",
            "/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent/",
            "/openai/v1/realtime?model=gpt-realtime",
            "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?alt=json",
            "/v1/realtime/calls",
            "/v1/realtime/client_secrets",
            "/v1beta/models/:generateContent",
            "/v1beta/models/:streamGenerateContent",
            "/v1beta/models/:countTokens",
            "/v1beta/models/gemini/pro:generateContent",
            "/v1beta/models/gemini/pro:streamGenerateContent",
            "/v1beta/models/gemini/pro:countTokens",
            "/v1beta/models/gemini-2.5-pro:generateContent/extra",
            "/v1beta/models/gemini-2.5-pro:streamGenerateContent/",
            "/v1beta/models/gemini-2.5-pro:countTokens/extra",
            "/v1beta/models/gemini-2.5-pro:generateContents",
            "/v1beta/modelsx/gemini-2.5-pro:generateContent",
            "/v1beta/model/gemini-2.5-pro:countTokens",
            "/v1",
            "/api/v1/messages",
            "",
        ] {
            assert_eq!(
                RequestEventKind::from_path(path),
                RequestEventKind::Other,
                "path {path:?} must classify as other"
            );
        }
    }

    #[test]
    fn effective_gives_source_kind_renewal_precedence() {
        for kind in [
            RequestEventKind::OpenaiResponses,
            RequestEventKind::GeminiGenerateContent,
            RequestEventKind::GeminiCountTokens,
        ] {
            assert_eq!(
                RequestEventKind::effective(Some("renewal"), Some(kind)),
                RequestEventKind::Renewal
            );
            assert_eq!(RequestEventKind::effective(None, Some(kind)), kind);
        }
        assert_eq!(
            RequestEventKind::effective(Some("renewal"), Some(RequestEventKind::Messages)),
            RequestEventKind::Renewal
        );
        assert_eq!(
            RequestEventKind::effective(Some("renewal"), None),
            RequestEventKind::Renewal
        );
        assert_eq!(
            RequestEventKind::effective(Some("proxy"), Some(RequestEventKind::Files)),
            RequestEventKind::Files
        );
        assert_eq!(
            RequestEventKind::effective(None, Some(RequestEventKind::Models)),
            RequestEventKind::Models
        );
        assert_eq!(
            RequestEventKind::effective(Some("proxy"), None),
            RequestEventKind::Unclassified
        );
        assert_eq!(
            RequestEventKind::effective(None, None),
            RequestEventKind::Unclassified
        );
    }

    #[test]
    fn as_str_roundtrips_through_from_str_and_serde() {
        for kind in [
            RequestEventKind::Messages,
            RequestEventKind::CountTokens,
            RequestEventKind::OpenaiResponses,
            RequestEventKind::GeminiGenerateContent,
            RequestEventKind::GeminiCountTokens,
            RequestEventKind::ChatCompletions,
            RequestEventKind::Completions,
            RequestEventKind::Embeddings,
            RequestEventKind::Moderations,
            RequestEventKind::Audio,
            RequestEventKind::Images,
            RequestEventKind::CodexAuxiliary,
            RequestEventKind::GeminiPredict,
            RequestEventKind::Models,
            RequestEventKind::Files,
            RequestEventKind::Other,
            RequestEventKind::Renewal,
            RequestEventKind::Unclassified,
        ] {
            let parsed: RequestEventKind = kind.as_str().parse().expect("from_str roundtrip");
            assert_eq!(parsed, kind);
            let json = serde_json::to_string(&kind).expect("serialize kind");
            assert_eq!(json, format!("\"{}\"", kind.as_str()));
        }
        assert!("bogus".parse::<RequestEventKind>().is_err());
    }

    #[test]
    fn xai_prefix_strips_to_matching_canonical_event_kinds() {
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/responses"),
            RequestEventKind::OpenaiResponses
        );
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/chat/completions"),
            RequestEventKind::ChatCompletions
        );
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/models"),
            RequestEventKind::Models
        );
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/images/generations"),
            RequestEventKind::Images
        );
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/image-generation-models"),
            RequestEventKind::Models
        );
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/image-generation-models/grok-imagine-image"),
            RequestEventKind::Models
        );
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/image-generation-modelsx"),
            RequestEventKind::Other
        );
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/tts"),
            RequestEventKind::Audio
        );
        assert_eq!(
            RequestEventKind::from_path("/v1/tts"),
            RequestEventKind::Audio
        );
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/images/edits"),
            RequestEventKind::Images
        );
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/videos/generations"),
            RequestEventKind::Other
        );
        assert_eq!(
            RequestEventKind::from_path("/xai/v1/videos/vid_123"),
            RequestEventKind::Other
        );
    }

    #[test]
    fn muse_paths_map_to_existing_event_kinds() {
        for (path, expected) in [
            ("/muse/v1/messages", RequestEventKind::Messages),
            (
                "/muse/v1/messages/count_tokens",
                RequestEventKind::CountTokens,
            ),
            ("/muse/v1/responses", RequestEventKind::OpenaiResponses),
            (
                "/muse/v1/responses/input_tokens",
                RequestEventKind::CountTokens,
            ),
            ("/muse/v1/responses/resp_1", RequestEventKind::Other),
            ("/muse/v1/responses/resp_1/cancel", RequestEventKind::Other),
            (
                "/muse/v1/chat/completions",
                RequestEventKind::ChatCompletions,
            ),
            ("/muse/v1/images/generations", RequestEventKind::Images),
            ("/muse/v1/images/edits", RequestEventKind::Images),
            ("/muse/v1/files", RequestEventKind::Files),
            ("/muse/v1/files/file-1/content", RequestEventKind::Files),
            ("/muse/v1/models", RequestEventKind::Models),
            ("/muse/v1/asr/transcribe", RequestEventKind::Audio),
            ("/muse/v1/asr/realtime", RequestEventKind::Audio),
            ("/muse/v1/voice/realtime", RequestEventKind::Audio),
            ("/v1/voice/realtime", RequestEventKind::Audio),
            ("/muse/v1/videos", RequestEventKind::Other),
            ("/muse/v1/videos/video_1", RequestEventKind::Other),
            ("/muse/v1/containers/cntr_1", RequestEventKind::Other),
            ("/muse/v1/3d/generation", RequestEventKind::Other),
            ("/muse/v1/status", RequestEventKind::Other),
            ("/muse-code/models", RequestEventKind::Models),
            ("/muse/muse-code/models", RequestEventKind::Models),
            ("/muse-code/search", RequestEventKind::Other),
            ("/muse/muse-code/browser_open", RequestEventKind::Other),
            ("/muse-codex/models", RequestEventKind::Other),
        ] {
            assert_eq!(RequestEventKind::from_path(path), expected, "{path}");
        }
    }
}
