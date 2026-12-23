//! What one Gemini Live client frame adds to the session.
//!
//! No request floor applies. Media whose size is not in the frame, such as a file
//! reference, adds nothing: the next usage report charges it in full.

use std::borrow::Cow;
use std::fmt;

use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use super::{audio, is_audio, is_image, is_search_tool, supports_audio_clips};
use crate::provider_image_tokens::{dimensions_base64, gemini_image_tokens};

/// Text and images are in tokens. Audio stays in microseconds so that short
/// frames do not each round up.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct GeminiIncrement {
    pub(crate) text: u64,
    pub(crate) audio_micros: u64,
    pub(crate) images: u64,
}

/// New tools of a `contextUpdate`. An empty list removes every tool.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct LiveToolsUpdate {
    pub(crate) tokens: u64,
    pub(crate) search: bool,
}

/// The facts of one client frame that turn state and limits use.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct LiveClientFrame {
    /// `clientContent.turns`, `toolResponse` and `realtimeInput.text`.
    pub(crate) history: GeminiIncrement,
    /// `realtimeInput` audio and video. The provider bills it only for a turn.
    pub(crate) realtime: GeminiIncrement,
    /// `realtimeInput.text` is not empty.
    pub(crate) realtime_text: bool,
    pub(crate) activity_start: bool,
    pub(crate) activity_end: bool,
    pub(crate) audio_stream_end: bool,
    pub(crate) client_content: bool,
    /// `clientContent.turnComplete`.
    pub(crate) turn_complete: bool,
    /// The frame has a tool result that is not `SILENT`.
    pub(crate) answers_tool: bool,
    /// Tokens of a new system instruction.
    pub(crate) system: Option<GeminiIncrement>,
    pub(crate) tools: Option<LiveToolsUpdate>,
}

/// Estimates a system instruction, contents or a tool list. `resolution` is the
/// session's `mediaResolution`.
pub(crate) fn estimate_gemini_increment(
    content: &Value,
    model: &str,
    resolution: Option<&Value>,
) -> GeminiIncrement {
    // Any JSON value converts.
    let content = Json::deserialize(content).unwrap_or(Json::Null);
    let mut walk = Walk::new(model, resolution);
    walk.content(&content);
    walk.finish()
}

/// Tokens of text that is `bytes` long, rounded up.
pub(crate) fn text_tokens(bytes: usize) -> u64 {
    (bytes as u64).div_ceil(4)
}

/// Reads a client frame once. Media is measured in place, not copied.
pub(crate) fn estimate_live_client_frame(
    frame: &[u8],
    model: &str,
    resolution: Option<&Value>,
) -> Result<LiveClientFrame, sonic_rs::Error> {
    let frame: Json<'_> = sonic_rs::from_slice(frame)?;
    let mut facts = LiveClientFrame::default();
    let mut history = Walk::new(model, resolution);
    let mut realtime = Walk::new(model, resolution);

    if let Some(input) = frame.get("realtimeInput", "realtime_input") {
        facts.activity_start = input.get("activityStart", "activity_start").is_some();
        facts.activity_end = input.get("activityEnd", "activity_end").is_some();
        facts.audio_stream_end = input.is_true("audioStreamEnd", "audio_stream_end");
        if let Some(text) = input.get("text", "text") {
            facts.realtime_text = text.as_str().is_some_and(|text| !text.is_empty());
            history.text(text);
        }
        if let Some(blob) = input.get("audio", "audio") {
            realtime.inline(Media::Audio, blob, None);
        }
        if let Some(blob) = input.get("video", "video") {
            realtime.inline(Media::Image, blob, None);
        }
        for blob in input
            .get("mediaChunks", "media_chunks")
            .map_or(&[][..], Json::items)
        {
            if let Some(kind) = Media::of(blob) {
                realtime.inline(kind, blob, None);
            }
        }
    }

    if let Some(content) = frame.get("clientContent", "client_content") {
        facts.client_content = true;
        facts.turn_complete = content.is_true("turnComplete", "turn_complete");
        if let Some(turns) = content.get("turns", "turns") {
            history.content(turns);
        }
    }

    if let Some(response) = frame.get("toolResponse", "tool_response") {
        for result in response
            .get("functionResponses", "function_responses")
            .map_or(&[][..], Json::items)
        {
            let scheduling = |value: &Json<'_>| {
                value
                    .get("scheduling", "scheduling")
                    .and_then(Json::as_str)
                    .map(|scheduling| scheduling == "SILENT")
            };
            // Some clients put `scheduling` inside the result.
            let silent = scheduling(result)
                .or_else(|| scheduling(result.get("response", "response")?))
                .unwrap_or(false);
            facts.answers_tool |= !silent;
            // A result can carry media in `parts`, as a content does.
            history.content(result);
        }
    }

    if let Some(update) = frame.get("contextUpdate", "context_update") {
        facts.system = update
            .get("systemInstruction", "system_instruction")
            .map(|system| {
                let mut walk = Walk::new(model, resolution);
                walk.content(system);
                walk.finish()
            });
        // The list is wrapped: `contextUpdate.tools.tools`.
        facts.tools = update.get("tools", "tools").map(|tools| {
            let list = match tools {
                Json::Array(list) => list,
                wrapper => wrapper.get("tools", "tools").map_or(&[][..], Json::items),
            };
            LiveToolsUpdate {
                tokens: text_tokens(list.iter().map(Json::text_bytes).sum()),
                search: list.iter().any(Json::is_search_tool),
            }
        });
    }

    facts.history = history.finish();
    facts.realtime = realtime.finish();
    Ok(facts)
}

#[derive(Clone, Copy)]
enum Media {
    Audio,
    Image,
}

impl Media {
    fn of(source: &Json<'_>) -> Option<Self> {
        let mime = source.mime()?;
        if is_audio(mime) {
            Some(Self::Audio)
        } else if is_image(mime) {
            Some(Self::Image)
        } else {
            None
        }
    }
}

/// Follows the positions of the request estimate in the parent module.
struct Walk<'a> {
    model: &'a str,
    resolution: Option<&'a Value>,
    text_bytes: usize,
    audio_micros: u64,
    images: u64,
}

impl<'a> Walk<'a> {
    fn new(model: &'a str, resolution: Option<&'a Value>) -> Self {
        Self {
            model,
            resolution,
            text_bytes: 0,
            audio_micros: 0,
            images: 0,
        }
    }

    fn finish(self) -> GeminiIncrement {
        GeminiIncrement {
            text: text_tokens(self.text_bytes),
            audio_micros: self.audio_micros,
            images: self.images,
        }
    }

    fn text(&mut self, value: &Json<'_>) {
        self.text_bytes = self.text_bytes.saturating_add(value.text_bytes());
    }

    fn content(&mut self, value: &Json<'_>) {
        match value {
            Json::Array(items) => items.iter().for_each(|item| self.content(item)),
            Json::Object(fields) => {
                for (key, child) in fields {
                    match child {
                        Json::Array(parts) if key == "parts" => {
                            parts.iter().for_each(|part| self.part(part));
                        }
                        _ => self.text(child),
                    }
                }
            }
            _ => self.text(value),
        }
    }

    fn part(&mut self, part: &Json<'_>) {
        let Json::Object(fields) = part else {
            return self.text(part);
        };
        for (key, child) in fields {
            match key.as_ref() {
                "inlineData" | "inline_data" => {
                    if let Some(kind) = Media::of(child) {
                        self.inline(kind, child, Some(part));
                    }
                }
                "fileData" | "file_data" => self.file(child, part),
                "functionResponse" | "function_response" => self.content(child),
                _ => self.text(child),
            }
        }
    }

    fn inline(&mut self, kind: Media, blob: &Json<'_>, part: Option<&Json<'_>>) {
        let Some(data) = blob
            .get("data", "data")
            .and_then(Json::as_str)
            .filter(|data| !data.is_empty())
        else {
            return;
        };
        match kind {
            Media::Audio => {
                // Live audio is raw PCM unless it says otherwise.
                let micros = audio::inline_micros(data, blob.mime().unwrap_or("audio/pcm"));
                self.audio(Some(micros), part);
            }
            Media::Image => self.image(part, dimensions_base64(data)),
        }
    }

    fn file(&mut self, source: &Json<'_>, part: &Json<'_>) {
        match Media::of(source) {
            // Only a clip bounds the length of a referenced recording.
            Some(Media::Audio) => self.audio(None, Some(part)),
            Some(Media::Image) => self.image(Some(part), None),
            None => {}
        }
    }

    fn audio(&mut self, micros: Option<u64>, part: Option<&Json<'_>>) {
        let clip = part
            .and_then(|part| part.get("audioMetadata", "audio_metadata"))
            .filter(|_| supports_audio_clips(self.model));
        let micros = match clip {
            Some(clip) => {
                let millis = micros.map(|micros| micros.div_ceil(1_000));
                audio::clipped_millis(millis, &clip.to_value())
                    .map(|millis| millis.saturating_mul(1_000))
            }
            None => micros,
        };
        self.audio_micros = self.audio_micros.saturating_add(micros.unwrap_or(0));
    }

    fn image(&mut self, part: Option<&Json<'_>>, dimensions: Option<(u32, u32)>) {
        let own = part
            .and_then(|part| part.get("mediaResolution", "media_resolution"))
            .map(Json::to_value);
        self.images = self.images.saturating_add(gemini_image_tokens(
            self.model,
            own.as_ref().or(self.resolution),
            dimensions,
        ));
    }
}

/// JSON that borrows its strings from the frame. Only a string with an escape
/// sequence is owned, and Base64 has none.
enum Json<'a> {
    Null,
    Bool(bool),
    Number,
    String(Cow<'a, str>),
    Array(Vec<Json<'a>>),
    Object(Vec<(Cow<'a, str>, Json<'a>)>),
}

impl<'a> Json<'a> {
    /// The field in either spelling, unless it is null.
    fn get(&self, camel: &str, snake: &str) -> Option<&Json<'a>> {
        let Self::Object(fields) = self else {
            return None;
        };
        fields
            .iter()
            .find(|(key, value)| (key == camel || key == snake) && !matches!(value, Self::Null))
            .map(|(_, value)| value)
    }

    fn is_true(&self, camel: &str, snake: &str) -> bool {
        matches!(self.get(camel, snake), Some(Self::Bool(true)))
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    fn items(&self) -> &[Json<'a>] {
        match self {
            Self::Array(items) => items,
            _ => &[],
        }
    }

    fn mime(&self) -> Option<&str> {
        self.get("mimeType", "mime_type").and_then(Json::as_str)
    }

    /// Length of every string value, as the request estimate counts it.
    fn text_bytes(&self) -> usize {
        match self {
            Self::String(text) => text.len(),
            Self::Array(items) => items.iter().map(Self::text_bytes).sum(),
            Self::Object(fields) => fields.iter().map(|(_, value)| value.text_bytes()).sum(),
            Self::Null | Self::Bool(_) | Self::Number => 0,
        }
    }

    fn is_search_tool(&self) -> bool {
        matches!(self, Self::Object(fields) if fields
            .iter()
            .any(|(key, value)| is_search_tool(key) && !matches!(value, Self::Null)))
    }

    /// For small metadata objects. Their numbers are not used.
    fn to_value(&self) -> Value {
        match self {
            Self::Null | Self::Number => Value::Null,
            Self::Bool(value) => Value::Bool(*value),
            Self::String(text) => Value::String(text.to_string()),
            Self::Array(items) => items.iter().map(Self::to_value).collect(),
            Self::Object(fields) => fields
                .iter()
                .map(|(key, value)| (key.to_string(), value.to_value()))
                .collect(),
        }
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for Json<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct JsonVisitor;

        impl<'de> Visitor<'de> for JsonVisitor {
            type Value = Json<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON value")
            }

            fn visit_unit<E>(self) -> Result<Json<'de>, E> {
                Ok(Json::Null)
            }

            fn visit_bool<E>(self, value: bool) -> Result<Json<'de>, E> {
                Ok(Json::Bool(value))
            }

            fn visit_i64<E>(self, _: i64) -> Result<Json<'de>, E> {
                Ok(Json::Number)
            }

            fn visit_u64<E>(self, _: u64) -> Result<Json<'de>, E> {
                Ok(Json::Number)
            }

            fn visit_f64<E>(self, _: f64) -> Result<Json<'de>, E> {
                Ok(Json::Number)
            }

            fn visit_borrowed_str<E>(self, text: &'de str) -> Result<Json<'de>, E> {
                Ok(Json::String(Cow::Borrowed(text)))
            }

            fn visit_str<E>(self, text: &str) -> Result<Json<'de>, E> {
                Ok(Json::String(Cow::Owned(text.to_owned())))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json<'de>, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Json::Array(items))
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json<'de>, A::Error> {
                let mut fields = Vec::new();
                // `Cow<str>` as a key type would always allocate.
                while let Some((key, value)) = map.next_entry::<Json<'de>, _>()? {
                    if let Json::String(key) = key {
                        fields.push((key, value));
                    }
                }
                Ok(Json::Object(fields))
            }
        }

        deserializer.deserialize_any(JsonVisitor)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const MODEL: &str = "gemini-3.8-live";
    /// One second of 16 kHz PCM16.
    const SECOND: usize = 32_000;

    fn base64(bytes: usize) -> String {
        "A".repeat((bytes * 4).div_ceil(3))
    }

    fn frame(value: &Value) -> LiveClientFrame {
        estimate_live_client_frame(value.to_string().as_bytes(), MODEL, None).unwrap()
    }

    fn text(tokens: u64) -> GeminiIncrement {
        GeminiIncrement {
            text: tokens,
            ..Default::default()
        }
    }

    #[test]
    fn realtime_media_is_measured_apart_from_history() {
        let audio = json!({"mimeType": "audio/pcm;rate=16000", "data": base64(SECOND)});
        let snake_audio = json!({"mime_type": "audio/pcm;rate=16000", "data": base64(SECOND)});
        let image = json!({"mimeType": "image/jpeg", "data": "AAAA"});
        let second = GeminiIncrement {
            audio_micros: 1_000_000,
            ..Default::default()
        };
        for (value, expected) in [
            (json!({"realtimeInput": {"audio": &audio}}), second),
            (json!({"realtime_input": {"audio": &snake_audio}}), second),
            // Raw PCM is the documented default.
            (
                json!({"realtimeInput": {"audio": {"data": base64(SECOND)}}}),
                second,
            ),
            (
                json!({"realtimeInput": {"video": &image}}),
                GeminiIncrement {
                    images: 1_120,
                    ..Default::default()
                },
            ),
            // Every chunk counts.
            (
                json!({"realtimeInput": {"mediaChunks": [&audio, &image, &audio]}}),
                GeminiIncrement {
                    audio_micros: 2_000_000,
                    images: 1_120,
                    text: 0,
                },
            ),
            (
                json!({"realtime_input": {"media_chunks": [&snake_audio]}}),
                second,
            ),
            (
                json!({"realtimeInput": {"audio": {"mimeType": "audio/pcm", "data": ""}}}),
                GeminiIncrement::default(),
            ),
        ] {
            let facts = frame(&value);
            assert_eq!(facts.realtime, expected);
            assert_eq!(facts.history, GeminiIncrement::default());
        }
    }

    #[test]
    fn media_resolution_of_the_session_and_the_part_is_applied() {
        let blob = json!({"mimeType": "image/jpeg", "data": "AAAA"});
        let low = json!("MEDIA_RESOLUTION_LOW");
        let images = |value: Value| {
            let facts = estimate_live_client_frame(value.to_string().as_bytes(), MODEL, Some(&low))
                .unwrap();
            facts.realtime.images + facts.history.images
        };
        assert_eq!(images(json!({"realtimeInput": {"video": &blob}})), 280);
        assert_eq!(
            images(json!({"clientContent": {"turns": [{"parts": [
                {"inlineData": &blob, "mediaResolution": {"level": "MEDIA_RESOLUTION_MEDIUM"}}
            ]}]}})),
            560
        );
    }

    #[test]
    fn text_has_no_floor_and_rounds_up() {
        for (value, tokens) in [
            (json!({"realtimeInput": {"text": "hi"}}), 1),
            (json!({"realtime_input": {"text": "x".repeat(41)}}), 11),
            (
                json!({"clientContent": {"turns": [{"parts": [{"text": "x".repeat(400)}]}]}}),
                100,
            ),
            (
                json!({"client_content": {"turns": [{"parts": [{"text": "x".repeat(400)}]}]}}),
                100,
            ),
            (json!({"realtimeInput": {"text": ""}}), 0),
        ] {
            let facts = frame(&value);
            assert_eq!(facts.history, text(tokens), "{value}");
            assert_eq!(facts.realtime, GeminiIncrement::default());
        }
        assert!(frame(&json!({"realtimeInput": {"text": "hi"}})).realtime_text);
        assert!(!frame(&json!({"realtimeInput": {"text": ""}})).realtime_text);
    }

    #[test]
    fn media_in_history_is_not_counted_as_text() {
        let facts = frame(&json!({"clientContent": {"turns": [{"parts": [
            {"text": "x".repeat(40)},
            {"inlineData": {"mimeType": "audio/pcm", "data": base64(SECOND)}},
            {"inline_data": {"mime_type": "image/heic", "data": base64(SECOND)}},
            // Sizes that only the provider knows.
            {"fileData": {"mimeType": "audio/mpeg", "fileUri": "files/recording"}},
            {"inlineData": {"mimeType": "application/pdf", "data": base64(SECOND)}},
        ]}]}}));
        assert_eq!(
            facts.history,
            GeminiIncrement {
                text: 10,
                audio_micros: 1_000_000,
                images: 1_120,
            }
        );
    }

    #[test]
    fn a_clip_bounds_audio_only_on_models_that_slice() {
        let turn = json!({"clientContent": {"turns": [{"parts": [{
            "fileData": {"mimeType": "audio/mpeg", "fileUri": "files/recording"},
            "audioMetadata": {"startOffset": "60s", "endOffset": "180s"},
        }]}]}})
        .to_string();
        for (model, millis) in [("gemini-helium", 120_000), (MODEL, 0)] {
            let facts = estimate_live_client_frame(turn.as_bytes(), model, None).unwrap();
            assert_eq!(facts.history.audio_micros, millis * 1_000, "{model}");
        }
    }

    #[test]
    fn tool_results_count_as_history_and_say_whether_they_need_an_answer() {
        let reply = |scheduling: Value| {
            frame(&json!({"toolResponse": {"functionResponses": [
                {"scheduling": scheduling, "response": {"output": "x".repeat(400)}}
            ]}}))
        };
        assert!(reply(Value::Null).answers_tool);
        assert_eq!(reply(Value::Null).history, text(100));
        assert!(reply(json!("WHEN_IDLE")).answers_tool);
        let silent = reply(json!("SILENT"));
        assert!(!silent.answers_tool);
        assert_eq!(silent.history, text(102));

        let snake = frame(&json!({"tool_response": {"function_responses": [
            {"response": {"scheduling": "SILENT"}},
            {"parts": [{"inline_data": {"mime_type": "audio/pcm", "data": base64(SECOND)}}]},
        ]}}));
        assert!(snake.answers_tool);
        assert_eq!(snake.history.audio_micros, 1_000_000);
        assert!(!frame(&json!({"toolResponse": {"functionResponses": []}})).answers_tool);
    }

    #[test]
    fn turn_signals_are_read_in_both_spellings() {
        for value in [
            json!({"realtimeInput": {"activityStart": {}}}),
            json!({"realtime_input": {"activity_start": {}}}),
        ] {
            assert!(frame(&value).activity_start, "{value}");
        }
        for value in [
            json!({"realtimeInput": {"activityEnd": {}, "audioStreamEnd": true}}),
            json!({"realtime_input": {"activity_end": {}, "audio_stream_end": true}}),
        ] {
            let facts = frame(&value);
            assert!(facts.activity_end && facts.audio_stream_end, "{value}");
            assert!(!facts.activity_start);
        }
        for value in [
            json!({"clientContent": {"turnComplete": true}}),
            json!({"client_content": {"turn_complete": true}}),
        ] {
            let facts = frame(&value);
            assert!(facts.client_content && facts.turn_complete, "{value}");
        }
        let open = frame(&json!({"clientContent": {"turns": [], "turnComplete": false}}));
        assert!(open.client_content && !open.turn_complete);
        assert_eq!(
            frame(&json!({"realtimeInput": {"activityStart": null}})),
            LiveClientFrame::default()
        );
    }

    #[test]
    fn a_context_update_keeps_replaces_or_removes_tools() {
        let tools = |update: Value| frame(&json!({"contextUpdate": update})).tools;
        let declaration =
            json!({"functionDeclarations": [{"name": "f", "description": "x".repeat(399)}]});
        let expected = |tokens, search| Some(LiveToolsUpdate { tokens, search });

        assert_eq!(tools(json!({})), None);
        assert_eq!(tools(json!({"tools": null})), None);
        assert_eq!(tools(json!({"tools": {}})), expected(0, false));
        assert_eq!(tools(json!({"tools": {"tools": []}})), expected(0, false));
        assert_eq!(
            tools(json!({"tools": {"tools": [&declaration]}})),
            expected(100, false)
        );
        assert_eq!(
            tools(json!({"tools": [&declaration, {"googleSearch": {}}]})),
            expected(100, true)
        );
        assert_eq!(
            frame(&json!({"context_update": {"tools": {"tools": [{"google_search": {}}]}}})).tools,
            expected(0, true)
        );

        for update in [
            json!({"contextUpdate": {"systemInstruction": {"parts": [{"text": "x".repeat(40)}]}}}),
            json!({"context_update": {"system_instruction": {"parts": [{"text": "x".repeat(40)}]}}}),
        ] {
            let facts = frame(&update);
            assert_eq!(facts.system, Some(text(10)));
            assert_eq!(facts.tools, None);
        }
    }

    #[test]
    fn a_setup_value_and_an_update_frame_give_the_same_estimate() {
        let system = json!({"parts": [{"text": "x".repeat(4_001)}]});
        let tools = json!([{"functionDeclarations": [{"name": "lookup", "parameters": {
            "type": "OBJECT", "properties": {"parts": {"type": "STRING"}}}}]}]);
        let facts = frame(&json!({"contextUpdate": {
            "systemInstruction": &system, "tools": {"tools": &tools}}}));
        let system = estimate_gemini_increment(&system, MODEL, None);
        assert_eq!(system, text(1_001));
        assert_eq!(facts.system, Some(system));
        let tools = estimate_gemini_increment(&tools, MODEL, None);
        assert_eq!(tools, text(5));
        assert_eq!(facts.tools.unwrap().tokens, tools.text);
    }

    #[test]
    fn media_is_borrowed_from_the_frame() {
        let raw = json!({"realtimeInput": {"audio": {"data": base64(SECOND)}}}).to_string();
        let parsed: Json<'_> = sonic_rs::from_slice(raw.as_bytes()).unwrap();
        let data = parsed
            .get("realtimeInput", "realtime_input")
            .and_then(|input| input.get("audio", "audio")?.get("data", "data"));
        assert!(matches!(data, Some(Json::String(Cow::Borrowed(_)))));
    }

    #[test]
    fn a_frame_that_is_not_json_is_an_error() {
        assert!(estimate_live_client_frame(b"{\"realtimeInput\":", MODEL, None).is_err());
        assert_eq!(frame(&json!([])), LiveClientFrame::default());
    }
}
