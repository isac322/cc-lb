//! Native media admission quantities. Routing prefixes and observed usage are separate.

mod audio;
mod live;

use cc_lb_domain::UpstreamKind;
use serde_json::Value;

use crate::lifecycle::{
    DEFAULT_MAX_INPUT_ESTIMATE, INPUT_ESTIMATE_MAX_BYTES, INPUT_ESTIMATE_MAX_NODES,
};
pub(crate) use audio::{inline_audio_millis, offset_millis};
pub(crate) use live::{
    GeminiIncrement, LiveClientFrame, estimate_gemini_increment, estimate_live_client_frame,
};

use crate::provider_capability::{ProviderCapability, gemini_model_family};
use crate::provider_image_tokens::{
    dimensions_base64, gemini_image_tokens, muse_image_tokens, openai_image_tokens,
    xai_image_tokens,
};

/// Google limits audio per prompt to about one million tokens, the input window.
/// Audio of unknown length reserves this much once per request.
const OPAQUE_AUDIO_TOKENS: u64 = cc_lb_pricing::OPAQUE_CACHE_WORST_CASE_INPUT_TOKENS;
/// Gemini embedding models reject audio longer than 180 seconds.
const EMBEDDING_AUDIO_MAX_MILLIS: u64 = 180_000;

/// `tokens` includes `audio` and `images`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ProviderInputEstimate {
    pub(crate) tokens: i64,
    pub(crate) audio: u64,
    pub(crate) images: u64,
}

#[derive(Clone, Copy)]
enum Contract {
    Openai,
    Xai,
    Muse,
    Gemini,
}

#[derive(Clone, Copy)]
enum Position {
    Generic,
    Messages,
    Message,
    Responses,
    ResponseItem,
    ResponseParts,
    ResponsePart,
    ChatParts,
    ChatPart,
    GeminiContents,
    GeminiContent,
    GeminiParts,
    GeminiPart,
    GeminiFunctionResponse,
    GeminiFunctionParts,
    GeminiFunctionPart,
    ImageUrl,
    GeminiMediaSource,
    /// Interaction input: content, or a step that holds content.
    Interaction,
    Payload,
}

struct Estimator<'a> {
    contract: Contract,
    model: &'a str,
    resolution: Option<&'a Value>,
    nodes: usize,
    bytes: usize,
    images: u64,
    audio: u64,
    opaque_audio: u64,
    audio_tokens_per_second: u64,
    audio_max_millis: Option<u64>,
    audio_clips: bool,
}

/// Returns `None` for operations whose existing generic or Anthropic estimate applies.
/// Without an `upstream`, audio counts at the higher rate of the two Gemini platforms.
pub(crate) fn estimate_provider_input(
    value: &Value,
    model: &str,
    capability: Option<ProviderCapability>,
    upstream: Option<UpstreamKind>,
) -> Option<ProviderInputEstimate> {
    let capability = capability?;
    let embedding = capability == ProviderCapability::GeminiEmbedContent;
    let interaction = capability == ProviderCapability::GeminiInteractions;
    let (contract, responses, chat, gemini) = match capability {
        ProviderCapability::OpenaiResponses
        | ProviderCapability::OpenaiResponsesCompact
        | ProviderCapability::OpenaiResponsesInputTokens => (Contract::Openai, true, false, false),
        ProviderCapability::XaiResponses | ProviderCapability::XaiResponsesCompact => {
            (Contract::Xai, true, false, false)
        }
        ProviderCapability::MuseResponses | ProviderCapability::MuseResponsesInputTokens => {
            (Contract::Muse, true, false, false)
        }
        ProviderCapability::MuseChatCompletions => (Contract::Muse, false, true, false),
        // Anthropic-shaped bodies keep the generic estimate, as for Anthropic.
        ProviderCapability::MuseMessages | ProviderCapability::MuseCountTokens => return None,
        // Not token-priced, or no model input at all.
        ProviderCapability::MuseStoredResponse
        | ProviderCapability::MuseImages
        | ProviderCapability::MuseVideos
        | ProviderCapability::MuseVideoResource
        | ProviderCapability::MuseFiles
        | ProviderCapability::MuseContainers
        | ProviderCapability::MuseModels
        | ProviderCapability::MuseStatus
        | ProviderCapability::MuseTranscribe
        | ProviderCapability::MuseClientModels
        | ProviderCapability::MuseClientTools
        | ProviderCapability::Muse3dGeneration
        | ProviderCapability::Muse3dJob => return None,
        ProviderCapability::OpenaiChatCompletions => (Contract::Openai, false, true, false),
        ProviderCapability::XaiChatCompletions => (Contract::Xai, false, true, false),
        ProviderCapability::GeminiOpenaiChatCompletions => (Contract::Gemini, false, true, false),
        ProviderCapability::GeminiGenerateContent
        | ProviderCapability::GeminiCountTokens
        | ProviderCapability::GeminiCachedContentsCreate
        | ProviderCapability::GeminiInteractions
        | ProviderCapability::GeminiEmbedContent => (Contract::Gemini, false, false, true),
        _ => return None,
    };
    let mut estimator = Estimator {
        contract,
        model,
        resolution: request_resolution(value),
        nodes: 0,
        bytes: 0,
        images: 0,
        audio: 0,
        opaque_audio: 0,
        audio_tokens_per_second: audio_tokens_per_second(model, upstream),
        audio_max_millis: embedding.then_some(EMBEDDING_AUDIO_MAX_MILLIS),
        // countTokens counts the whole file.
        audio_clips: capability != ProviderCapability::GeminiCountTokens
            && supports_audio_clips(model),
    };
    if embedding {
        estimator.walk_embedding(value);
        // Requests without audio keep the generic estimate.
        return (estimator.audio + estimator.opaque_audio > 0).then(|| estimator.finish());
    }
    for key in ["tools", "system", "messages", "instructions", "input"] {
        let position = match key {
            "messages" if chat => Position::Messages,
            "input" if responses => Position::Responses,
            "input" if interaction => Position::Interaction,
            _ => Position::Generic,
        };
        if let Some(selected) = value.get(key) {
            estimator.walk(selected, position);
        }
    }
    estimator.walk_system_and_contents(value, gemini);
    // Only a Live setup has this field.
    if capability == ProviderCapability::GeminiGenerateContent
        && let Some(transcription) = value
            .get("inputAudioTranscription")
            .or_else(|| value.get("input_audio_transcription"))
    {
        for (camel, snake) in [
            ("sourceText", "source_text"),
            ("customVocabulary", "custom_vocabulary"),
        ] {
            if let Some(text) = transcription
                .get(camel)
                .or_else(|| transcription.get(snake))
            {
                estimator.walk(text, Position::Generic);
            }
        }
    }
    if let Some(request) = wrapped_gemini_request(value) {
        estimator.resolution = request_resolution(request).or(estimator.resolution);
        if let Some(tools) = request.get("tools") {
            estimator.walk(tools, Position::Generic);
        }
        estimator.walk_system_and_contents(request, gemini);
    }
    Some(estimator.finish())
}

/// The request inside a countTokens body.
pub(crate) fn wrapped_gemini_request(value: &Value) -> Option<&Value> {
    value
        .get("generateContentRequest")
        .or_else(|| value.get("generate_content_request"))
}

/// Whether the model may run a billed Google Search. Google Maps is left out:
/// responses do not report its use.
pub(crate) fn gemini_search_requested(value: &Value) -> bool {
    value
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .flatten()
        .any(|(name, config)| is_search_tool(name) && !config.is_null())
}

/// Like [`gemini_search_requested`], for a tool list that names each `type`.
pub(crate) fn interaction_search_requested(value: &Value) -> bool {
    value
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|tool| tool.get("type").and_then(Value::as_str))
        .any(is_search_tool)
}

fn is_search_tool(name: &str) -> bool {
    matches!(
        name,
        "googleSearch"
            | "google_search"
            | "googleSearchRetrieval"
            | "google_search_retrieval"
            | "enterpriseWebSearch"
            | "enterprise_web_search"
    )
}

/// Google documents 32 tokens per second for the Developer API and 25 for Gemini 4 on
/// Vertex. Vertex responses for Gemini 3.8 also measure 25. The dedicated speech models
/// use 25 on both platforms. Other models use the higher rate.
pub(crate) fn audio_tokens_per_second(model: &str, upstream: Option<UpstreamKind>) -> u64 {
    let family = gemini_model_family(model);
    let speech = family
        .split('-')
        .any(|word| matches!(word, "transcribe" | "translate"));
    let vertex = matches!(
        upstream,
        Some(UpstreamKind::VertexApiKey | UpstreamKind::VertexCredential)
    );
    let fixed_rate = ["gemini-4", "gemini-helium", "gemini-3.8"]
        .iter()
        .any(|prefix| is_family(family, prefix));
    if speech || (vertex && fixed_rate) {
        25
    } else {
        32
    }
}

pub(crate) fn audio_tokens(millis: u64, tokens_per_second: u64) -> u64 {
    millis.saturating_mul(tokens_per_second).div_ceil(1_000)
}

/// Models that document `audioMetadata`. Others process the whole file.
fn supports_audio_clips(model: &str) -> bool {
    let family = gemini_model_family(model);
    [
        "gemini-4-carbon",
        "gemini-4-hydrogen",
        "gemini-4-neon",
        "gemini-helium",
    ]
    .iter()
    .any(|prefix| is_family(family, prefix))
}

fn is_family(model: &str, prefix: &str) -> bool {
    model
        .strip_prefix(prefix)
        .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('-'))
}

impl Estimator<'_> {
    fn finish(&self) -> ProviderInputEstimate {
        let audio = self.audio.saturating_add(self.opaque_audio);
        let tokens = (self.bytes as u64 / 4)
            .saturating_add(self.images)
            .saturating_add(audio);
        ProviderInputEstimate {
            tokens: i64::try_from(tokens)
                .unwrap_or(i64::MAX)
                .max(DEFAULT_MAX_INPUT_ESTIMATE),
            audio,
            images: self.images,
        }
    }

    fn walk_embedding(&mut self, value: &Value) {
        if let Some(content) = value.get("content") {
            self.walk(content, Position::GeminiContent);
        }
        let requests = value.get("requests").and_then(Value::as_array);
        for content in requests
            .into_iter()
            .flatten()
            .filter_map(|r| r.get("content"))
        {
            if self.exhausted() {
                break;
            }
            self.walk(content, Position::GeminiContent);
        }
    }
    fn walk_system_and_contents(&mut self, value: &Value, gemini: bool) {
        let system = value
            .get("systemInstruction")
            .or_else(|| gemini.then(|| value.get("system_instruction")).flatten());
        if let Some(system) = system {
            self.walk(
                system,
                if gemini {
                    Position::GeminiContent
                } else {
                    Position::Generic
                },
            );
        }
        if let Some(contents) = value.get("contents") {
            self.walk(
                contents,
                if gemini {
                    Position::GeminiContents
                } else {
                    Position::Generic
                },
            );
        }
    }
}

fn request_resolution(value: &Value) -> Option<&Value> {
    value
        .get("generationConfig")
        .or_else(|| value.get("generation_config"))
        .and_then(part_resolution)
}

fn part_resolution(value: &Value) -> Option<&Value> {
    value
        .get("mediaResolution")
        .or_else(|| value.get("media_resolution"))
}

fn source_mime(value: &Value) -> Option<&str> {
    value
        .get("mimeType")
        .or_else(|| value.get("mime_type"))
        .and_then(Value::as_str)
}

fn image_source(value: &Value) -> bool {
    source_mime(value).is_some_and(is_image)
}

fn is_image(mime: &str) -> bool {
    mime.starts_with("image/") && mime.len() > "image/".len()
}

fn audio_mime(value: &Value) -> Option<&str> {
    source_mime(value).filter(|mime| is_audio(mime))
}

fn is_audio(mime: &str) -> bool {
    mime.get(..6)
        .is_some_and(|kind| kind.eq_ignore_ascii_case("audio/"))
}

/// A data URL's metadata is bounded too; an arbitrary URL is never scanned or fetched.
fn data_url_dimensions(value: Option<&Value>) -> Option<(u32, u32)> {
    let text = value?.as_str()?;
    let prefix = text.as_bytes().get(..text.len().min(128))?;
    let comma = prefix.iter().position(|byte| *byte == b',')?;
    let metadata = std::str::from_utf8(&prefix[..comma]).ok()?;
    if !metadata.starts_with("data:") || !metadata.ends_with(";base64") {
        return None;
    }
    dimensions_base64(&text[comma + 1..])
}

impl Estimator<'_> {
    fn exhausted(&self) -> bool {
        self.nodes >= INPUT_ESTIMATE_MAX_NODES || self.bytes >= INPUT_ESTIMATE_MAX_BYTES
    }

    fn add_image(&mut self, detail: Option<&Value>, dimensions: Option<(u32, u32)>) {
        let tokens = match self.contract {
            Contract::Openai => openai_image_tokens(self.model, detail, dimensions),
            Contract::Xai => xai_image_tokens(),
            Contract::Muse => muse_image_tokens(),
            Contract::Gemini => gemini_image_tokens(self.model, detail, dimensions),
        };
        self.images = self.images.saturating_add(tokens);
    }

    /// `millis` is `None` when only the provider can read the duration.
    fn add_audio(&mut self, millis: Option<u64>, clip: Option<&Value>) {
        let millis = match clip.filter(|_| self.audio_clips) {
            Some(clip) => audio::clipped_millis(millis, clip),
            None => millis,
        };
        let tokens = |millis| audio_tokens(millis, self.audio_tokens_per_second);
        match (millis, self.audio_max_millis) {
            (Some(millis), max) => {
                let millis = millis.min(max.unwrap_or(u64::MAX));
                self.audio = self.audio.saturating_add(tokens(millis));
            }
            (None, Some(max)) => self.audio = self.audio.saturating_add(tokens(max)),
            // The limit covers the whole prompt, so several files share it.
            (None, None) => self.opaque_audio = OPAQUE_AUDIO_TOKENS,
        }
    }

    /// Returns whether `content` is an image or audio clip with its own estimate.
    fn add_interaction_media(&mut self, content: &Value, kind: Option<&str>) -> bool {
        let data = content.get("data").and_then(Value::as_str);
        match kind {
            Some("image") => {
                self.add_image(content.get("resolution"), data.and_then(dimensions_base64));
            }
            Some("audio") => {
                let mime = source_mime(content).unwrap_or_default();
                self.add_audio(data.map(|data| audio::inline_millis(data, mime)), None);
            }
            _ => return false,
        }
        true
    }

    fn walk(&mut self, value: &Value, position: Position) {
        if self.exhausted() {
            return;
        }
        self.nodes += 1;
        if matches!(position, Position::Payload) {
            return;
        }
        match value {
            Value::String(text) => {
                self.bytes = self
                    .bytes
                    .saturating_add(text.len())
                    .min(INPUT_ESTIMATE_MAX_BYTES);
            }
            Value::Array(items) => {
                let child_position = match position {
                    Position::Messages => Position::Message,
                    Position::Responses => Position::ResponseItem,
                    Position::ResponseParts => Position::ResponsePart,
                    Position::ChatParts => Position::ChatPart,
                    Position::GeminiContents => Position::GeminiContent,
                    Position::GeminiParts => Position::GeminiPart,
                    Position::GeminiFunctionParts => Position::GeminiFunctionPart,
                    Position::Interaction => Position::Interaction,
                    _ => Position::Generic,
                };
                for item in items {
                    if self.exhausted() {
                        break;
                    }
                    self.walk(item, child_position);
                }
            }
            Value::Object(fields) => {
                let native_type = value.get("type").and_then(Value::as_str);
                let response_image =
                    matches!(position, Position::ResponseItem | Position::ResponsePart)
                        && native_type == Some("input_image");
                let chat_image =
                    matches!(position, Position::ChatPart) && native_type == Some("image_url");
                if response_image || chat_image {
                    let url = value.get("image_url");
                    let (detail, dimensions) = if response_image {
                        (value.get("detail"), data_url_dimensions(url))
                    } else if let Some(url) = url.filter(|url| url.is_object()) {
                        (url.get("detail"), data_url_dimensions(url.get("url")))
                    } else {
                        (None, data_url_dimensions(url))
                    };
                    let detail = match self.contract {
                        Contract::Openai | Contract::Xai | Contract::Muse => detail,
                        // OpenAI detail is not Gemini's media-resolution control.
                        Contract::Gemini => part_resolution(value).or(self.resolution),
                    };
                    self.add_image(detail, dimensions);
                }
                let interaction_media = matches!(position, Position::Interaction)
                    && self.add_interaction_media(value, native_type);
                for (key, child) in fields {
                    if self.exhausted() {
                        break;
                    }
                    let child_position = match position {
                        _ if (response_image || chat_image) && key == "image_url" => {
                            if child.is_object() {
                                Position::ImageUrl
                            } else {
                                Position::Payload
                            }
                        }
                        _ if response_image && key == "file_id" => Position::Payload,
                        Position::Interaction
                            if interaction_media && matches!(key.as_str(), "data" | "uri") =>
                        {
                            Position::Payload
                        }
                        // Google counts a replayed thought by its tokens, not
                        // by the length of its signature.
                        Position::Interaction if key == "signature" => Position::Payload,
                        Position::Interaction
                            if child.is_array()
                                && (key == "content"
                                    || (key == "result"
                                        && native_type == Some("function_result"))) =>
                        {
                            Position::Interaction
                        }
                        Position::ImageUrl if key == "url" => Position::Payload,
                        Position::Message if key == "content" && child.is_array() => {
                            Position::ChatParts
                        }
                        Position::ResponseItem if key == "content" && child.is_array() => {
                            Position::ResponseParts
                        }
                        Position::ResponseItem
                            if key == "output"
                                && child.is_array()
                                && matches!(
                                    native_type,
                                    Some("function_call_output" | "custom_tool_call_output")
                                ) =>
                        {
                            Position::ResponseParts
                        }
                        Position::GeminiContent if key == "parts" && child.is_array() => {
                            Position::GeminiParts
                        }
                        Position::GeminiPart
                            if matches!(key.as_str(), "functionResponse" | "function_response") =>
                        {
                            Position::GeminiFunctionResponse
                        }
                        Position::GeminiFunctionResponse if key == "parts" && child.is_array() => {
                            Position::GeminiFunctionParts
                        }
                        Position::GeminiPart | Position::GeminiFunctionPart
                            if matches!(
                                key.as_str(),
                                "inlineData" | "inline_data" | "fileData" | "file_data"
                            ) && audio_mime(child).is_some() =>
                        {
                            let millis = child
                                .get("data")
                                .and_then(Value::as_str)
                                .zip(audio_mime(child))
                                .map(|(data, mime)| audio::inline_millis(data, mime));
                            let clip = value
                                .get("audioMetadata")
                                .or_else(|| value.get("audio_metadata"));
                            self.add_audio(millis, clip);
                            Position::GeminiMediaSource
                        }
                        Position::ChatPart
                            if matches!(self.contract, Contract::Gemini)
                                && native_type == Some("input_audio")
                                && key == "input_audio" =>
                        {
                            // Chat accepts only `wav` and `mp3`; both identify themselves.
                            let millis = child
                                .get("data")
                                .and_then(Value::as_str)
                                .map(|data| audio::inline_millis(data, ""));
                            self.add_audio(millis, None);
                            Position::GeminiMediaSource
                        }
                        Position::GeminiPart
                            if matches!(
                                key.as_str(),
                                "inlineData" | "inline_data" | "fileData" | "file_data"
                            ) && image_source(child) =>
                        {
                            let dimensions = if matches!(key.as_str(), "inlineData" | "inline_data")
                            {
                                child
                                    .get("data")
                                    .and_then(Value::as_str)
                                    .and_then(dimensions_base64)
                            } else {
                                None
                            };
                            self.add_image(part_resolution(value).or(self.resolution), dimensions);
                            Position::GeminiMediaSource
                        }
                        Position::GeminiMediaSource
                            if matches!(key.as_str(), "data" | "fileUri" | "file_uri") =>
                        {
                            Position::Payload
                        }
                        _ => Position::Generic,
                    };
                    self.walk(child, child_position);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn estimate(value: &Value, model: &str, capability: ProviderCapability) -> i64 {
        estimate_provider_input(value, model, Some(capability), None)
            .unwrap()
            .tokens
    }

    const MINUTE_OF_PCM16_MONO_16_KHZ: usize = 60 * 16_000 * 2;

    fn audio(value: &Value, model: &str, upstream: Option<UpstreamKind>) -> u64 {
        let capability = Some(ProviderCapability::GeminiGenerateContent);
        estimate_provider_input(value, model, capability, upstream)
            .unwrap()
            .audio
    }

    fn silence(bytes: usize) -> String {
        "A".repeat(bytes / 3 * 4)
    }

    #[test]
    fn a_minute_of_pcm_counts_seconds_not_base64_text() {
        let body = json!({"systemInstruction":{"parts":[{"text":"x".repeat(20_000)}]},
            "contents":[{"parts":[{"inlineData":{"mimeType":"audio/pcm;rate=16000",
                "data":silence(MINUTE_OF_PCM16_MONO_16_KHZ)}}]}]});
        let vertex = Some(UpstreamKind::VertexCredential);
        for (model, upstream, expected) in [
            ("gemini-3.8-flash", vertex, 1_500),
            ("gemini-helium", Some(UpstreamKind::VertexApiKey), 1_500),
            ("gemini-2.5-flash", vertex, 1_920),
            ("gemini-3.8-flash", Some(UpstreamKind::GeminiApiKey), 1_920),
            ("gemini-3.8-flash", None, 1_920),
            ("gemini-3.5-transcribe", None, 1_500),
        ] {
            assert_eq!(audio(&body, model, upstream), expected, "{model}");
        }
        // 20,000 text bytes, the MIME type and the audio.
        let capability = ProviderCapability::GeminiGenerateContent;
        assert_eq!(estimate(&body, "gemini-3.8-flash", capability), 6_925);
    }

    #[test]
    fn measured_vertex_audio_matches_reported_usage() {
        // 135,856 bytes of 16 kHz PCM16 were billed as 107 AUDIO tokens.
        let data = format!("{}AA", silence(135_855));
        let body = json!({"contents":[{"parts":[{"text":"Transcribe."},
            {"inline_data":{"mime_type":"audio/pcm","data":data}}]}]});
        let vertex = Some(UpstreamKind::VertexCredential);
        assert_eq!(audio(&body, "gemini-3.8-flash", vertex), 107);
        assert_eq!(audio(&body, "gemini-3.5-transcribe", vertex), 107);
    }

    #[test]
    fn referenced_audio_reserves_the_prompt_limit_once_unless_clipped() {
        let file = json!({"fileData":{"mimeType":"audio/mpeg","fileUri":"gs://b/eight-hours.mp3"}});
        let body = json!({"contents":[{"parts":[file.clone(), file.clone()]}]});
        assert_eq!(audio(&body, "gemini-helium", None), 1_048_576);

        let mut clipped = file;
        clipped["audioMetadata"] = json!({"startOffset":"60s","endOffset":"180s"});
        let body = json!({"contents":[{"parts":[clipped]}]});
        let vertex = Some(UpstreamKind::VertexCredential);
        assert_eq!(audio(&body, "gemini-helium", vertex), 3_000);
        // Gemini 3 and Argon do not slice, and countTokens ignores the clip.
        for model in ["gemini-3.8-flash", "gemini-4-argon"] {
            assert_eq!(audio(&body, model, vertex), 1_048_576, "{model}");
        }
        let counted = estimate(
            &body,
            "gemini-helium",
            ProviderCapability::GeminiCountTokens,
        );
        assert!(counted >= 1_048_576);
    }

    #[test]
    fn audio_counts_in_function_responses_chat_and_embeddings() {
        let data = silence(MINUTE_OF_PCM16_MONO_16_KHZ);
        for part in ["functionResponse", "function_response"] {
            let body = json!({"contents":[{"parts":[{part:{"name":"play","response":{},
                "parts":[{"inlineData":{"mimeType":"audio/l16","data":&data}}]}}]}]});
            assert_eq!(audio(&body, "gemini-helium", None), 1_920);
        }

        // Tool arguments may use the same names for ordinary data.
        let body = json!({"contents":[{"parts":[{"functionCall":{"args":{
            "inlineData":{"mimeType":"audio/l16","data":"x".repeat(40_000)}}}}]}]});
        assert_eq!(audio(&body, "gemini-helium", None), 0);

        let chat = json!({"messages":[{"role":"user","content":[{"type":"input_audio",
            "input_audio":{"format":"mp3","data":"x".repeat(100_000)}}]}]});
        let gemini = estimate_provider_input(
            &chat,
            "gemini-helium",
            Some(ProviderCapability::GeminiOpenaiChatCompletions),
            None,
        );
        // 75,000 unreadable bytes at the 6 kbit/s floor.
        assert_eq!(gemini.unwrap().audio, 3_200);
        let openai = estimate(
            &chat,
            "gpt-4o-audio-preview",
            ProviderCapability::OpenaiChatCompletions,
        );
        assert_eq!(openai, 25_004);

        let embed = |body: Value| {
            let capability = Some(ProviderCapability::GeminiEmbedContent);
            estimate_provider_input(&body, "gemini-embedding-2", capability, None)
        };
        let content = json!({"parts":[{"fileData":{"mimeType":"audio/wav","fileUri":"files/a"}}]});
        assert_eq!(embed(json!({"content":&content})).unwrap().audio, 5_760);
        let batch = json!({"requests":[{"content":&content},{"content":&content}]});
        assert_eq!(embed(batch).unwrap().audio, 11_520);
        assert_eq!(embed(json!({"content":{"parts":[{"text":"hi"}]}})), None);
    }

    #[test]
    fn responses_image_references_replace_payload_bytes_but_keep_metadata() {
        for reference in ["file_1".to_owned(), "f".repeat(40_000)] {
            let body = json!({
                "instructions": "x".repeat(20_000),
                "input": [{"role":"user","content":[
                    {"type":"input_image","file_id":reference,"detail":"low"}
                ]}]
            });
            // 20,000 instruction bytes + user(4), input_image(11), low(3).
            assert_eq!(
                estimate(&body, "gpt-4.1", ProviderCapability::OpenaiResponses),
                5_089
            );
        }
    }

    #[test]
    fn chat_images_and_responses_tool_output_use_native_content_positions() {
        let chat = json!({
            "instructions":"x".repeat(20_000),
            "messages":[{"role":"user","content":[
                {"type":"image_url","image_url":{"url":"x".repeat(40_000),"detail":"low"}}
            ]}]
        });
        assert_eq!(
            estimate(&chat, "gpt-4.1", ProviderCapability::OpenaiChatCompletions),
            5_089
        );
        let output = json!({
            "instructions":"x".repeat(20_000),
            "input":[{"type":"custom_tool_call_output","output":[
                {"type":"input_image","file_id":"f".repeat(40_000),"detail":"low"}
            ]}]
        });
        assert_eq!(
            estimate(&output, "gpt-4.1", ProviderCapability::OpenaiResponses),
            5_094
        );
    }

    #[test]
    fn tools_and_non_native_image_shapes_remain_ordinary_text() {
        let image = json!({"type":"input_image","image_url":"x".repeat(20_000),"detail":"low"});
        let tools = json!({"tools":[image.clone()]});
        assert_eq!(
            estimate(&tools, "gpt-4.1", ProviderCapability::OpenaiResponses),
            5_003
        );
        let tool_arguments = json!({"input":[{"type":"function_call","arguments":image}]});
        assert_eq!(
            estimate(
                &tool_arguments,
                "gpt-4.1",
                ProviderCapability::OpenaiResponses
            ),
            5_006
        );
        let wrong_wire = json!({"messages":[{"content":[
            {"type":"input_image","image_url":"x".repeat(20_000),"detail":"low"}
        ]}]});
        assert_eq!(
            estimate(
                &wrong_wire,
                "gpt-4.1",
                ProviderCapability::OpenaiChatCompletions
            ),
            5_003
        );
    }

    #[test]
    fn gemini_image_mime_is_required_and_reference_length_does_not_count() {
        for reference in ["gs://example/image".to_owned(), "f".repeat(40_000)] {
            let body = json!({"contents":[{"parts":[
                {"fileData":{"mimeType":"image/heic","fileUri":reference}}
            ]}]});
            assert_eq!(
                estimate(
                    &body,
                    "gemini-2.5-flash",
                    ProviderCapability::GeminiGenerateContent
                ),
                65_538
            );
        }
        for mime in ["video/mp4", "application/pdf", "application/octet-stream"] {
            let body = json!({"contents":[{"parts":[
                {"inlineData":{"mimeType":mime,"data":"x".repeat(40_000)}}
            ]}]});
            let expected = match mime {
                "application/octet-stream" => 10_006,
                "application/pdf" => 10_003,
                _ => 10_002,
            };
            assert_eq!(
                estimate(
                    &body,
                    "gemini-3-flash",
                    ProviderCapability::GeminiGenerateContent
                ),
                expected
            );
        }
    }

    #[test]
    fn gemini_nested_snake_case_system_instruction_keeps_native_vision_estimate() {
        let system = json!({"parts": [
            {"text": "x".repeat(20_000)},
            {"inline_data": {"mime_type":"image/heic", "data":"x".repeat(40_000)}},
        ]});
        let camel = json!({"generateContentRequest": {"systemInstruction": &system}});
        let snake = json!({"generateContentRequest": {"system_instruction": &system}});
        let capability = ProviderCapability::GeminiCountTokens;
        let canonical = estimate(&camel, "gemini-4", capability);
        assert!((5_000..10_000).contains(&canonical));
        assert_eq!(estimate(&snake, "gemini-4", capability), canonical);
    }

    #[test]
    fn resolution_precedence_wrappers_and_compat_contract_are_preserved() {
        let body = json!({
            "instructions":"x".repeat(20_000),
            "generationConfig":{"mediaResolution":"MEDIA_RESOLUTION_HIGH"},
            "contents":[{"parts":[
                {"inlineData":{"mimeType":"image/heic","data":"x".repeat(40_000)},
                 "mediaResolution":{"level":"MEDIA_RESOLUTION_LOW"}}
            ]}]
        });
        // image/heic(10) + MEDIA_RESOLUTION_LOW(20) remain metadata.
        assert_eq!(
            estimate(
                &body,
                "gemini-3-flash",
                ProviderCapability::GeminiGenerateContent
            ),
            5_287
        );
        let wrapped = json!({
            "instructions":"x".repeat(20_000),
            "generateContentRequest":{
                "generationConfig":{"mediaResolution":"MEDIA_RESOLUTION_MEDIUM"},
                "contents":[{"parts":[{"inlineData":{"mimeType":"image/heic","data":"x".repeat(40_000)}}]}]
            }
        });
        assert_eq!(
            estimate(
                &wrapped,
                "gemini-4-flash",
                ProviderCapability::GeminiCountTokens
            ),
            5_562
        );
        let compat = json!({
            "instructions":"x".repeat(20_000),
            "messages":[{"content":[{"type":"image_url","image_url":{"url":"https://example.com/a","detail":"low"}}]}]
        });
        // Chat detail remains metadata; it is not Gemini mediaResolution.
        assert_eq!(
            estimate(
                &compat,
                "gemini-3-flash",
                ProviderCapability::GeminiOpenaiChatCompletions
            ),
            6_123
        );
    }

    #[test]
    fn recognized_malformed_images_are_nonzero_without_payload_text() {
        for image in [
            json!({"type":"input_image"}),
            json!({"type":"input_image","image_url":null}),
            json!({"type":"input_image","image_url":{"url":7}}),
        ] {
            let body = json!({"input":[{"content":[image]}]});
            assert_eq!(
                estimate(&body, "unknown", ProviderCapability::OpenaiResponses),
                73_802
            );
        }
        let body = json!({"contents":[{"parts":[{"inlineData":{"mimeType":"image/heic"}}]}]});
        assert_eq!(
            estimate(
                &body,
                "gemini-2.5-flash",
                ProviderCapability::GeminiGenerateContent
            ),
            65_538
        );
    }

    #[test]
    fn request_floor_and_traversal_budgets_are_shared_with_text() {
        let body = json!({"input":[{"content":[{"type":"input_image","detail":"low","file_id":"file_1"}]}]});
        assert_eq!(
            estimate(&body, "gpt-4.1", ProviderCapability::OpenaiResponses),
            4_000
        );
        let node_limited = json!({
            "tools":vec![Value::Null; INPUT_ESTIMATE_MAX_NODES],
            "input":[{"content":[{"type":"input_image","file_id":"file_1"}]}]
        });
        assert_eq!(
            estimate(
                &node_limited,
                "unknown",
                ProviderCapability::OpenaiResponses
            ),
            4_000
        );
        let body = json!({
            "instructions":"x".repeat(INPUT_ESTIMATE_MAX_BYTES + 4),
            "input":[{"content":[{"type":"input_image","file_id":"file_1"}]}]
        });
        assert_eq!(
            estimate(&body, "unknown", ProviderCapability::OpenaiResponses),
            (INPUT_ESTIMATE_MAX_BYTES / 4) as i64
        );
    }

    #[test]
    fn xai_images_use_conservative_image_budget() {
        let low = json!({"input":[{"content":[{"type":"input_image","detail":"low","image_url":"https://example.com/a.png"}]}]});
        let high_unknown_dims = json!({"input":[{"content":[{"type":"input_image","detail":"high","image_url":"https://example.com/a.png"}]}]});
        let many_xai = json!({"input":[{"content":[
            {"type":"input_image","detail":"low","image_url":"https://example.com/1.png"},
            {"type":"input_image","detail":"high","image_url":"https://example.com/2.png"},
            {"type":"input_image","detail":"high","image_url":"https://example.com/3.png"},
            {"type":"input_image","detail":"high","image_url":"https://example.com/4.png"}
        ]}]});
        let single_low = estimate(&low, "grok-4.7", ProviderCapability::XaiResponses);
        let single_high = estimate(
            &high_unknown_dims,
            "grok-4.7",
            ProviderCapability::XaiResponses,
        );
        assert!(single_low >= 73_800, "{single_low}");
        assert!(single_high >= 73_800, "{single_high}");
        let many_estimate = estimate(&many_xai, "grok-4.7", ProviderCapability::XaiResponses);
        assert!(
            many_estimate >= 4 * 73_800,
            "multi-image xAI admission must stay conservative: {many_estimate}"
        );
    }

    #[test]
    fn muse_images_use_the_ceiling_and_messages_keep_the_generic_estimate() {
        let reference = "f".repeat(40_000);
        let responses = json!({"input": [{"role": "user", "content": [
            {"type": "input_image", "file_id": reference, "detail": "low"}
        ]}]});
        let chat = json!({"messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": reference}}
        ]}]});
        for (body, capability) in [
            (&responses, ProviderCapability::MuseResponses),
            (&responses, ProviderCapability::MuseResponsesInputTokens),
            (&chat, ProviderCapability::MuseChatCompletions),
        ] {
            let tokens = estimate(body, "muse-spark-1.3", capability);
            assert!((73_800..73_900).contains(&tokens), "{tokens}");
        }
        assert_eq!(
            estimate_provider_input(
                &chat,
                "muse-spark-1.3",
                Some(ProviderCapability::MuseMessages),
                None
            ),
            None
        );
    }
}
