//! The provider-owned resources that Gemini requests name.
//!
//! Only the protocol's reference fields are read, in both of their spellings.
//! Text, function arguments and function results are never searched.

use std::iter::once;

use super::*;
use crate::realtime_websocket::contains_bytes;

/// The camelCase and snake_case spelling of one field.
type Field = [&'static str; 2];

const CACHED_CONTENT: Field = ["cachedContent", "cached_content"];
const CLIENT_CONTENT: Field = ["clientContent", "client_content"];
const CONTEXT_UPDATE: Field = ["contextUpdate", "context_update"];
const FILE_DATA: Field = ["fileData", "file_data"];
const FILE_URI: Field = ["fileUri", "file_uri"];
const FUNCTION_RESPONSE: Field = ["functionResponse", "function_response"];
const FUNCTION_RESPONSES: Field = ["functionResponses", "function_responses"];
const GENERATE_CONTENT_REQUEST: Field = ["generateContentRequest", "generate_content_request"];
const GENERATION_CONFIG: Field = ["generationConfig", "generation_config"];
const MULTI_SPEAKER: Field = ["multiSpeakerVoiceConfig", "multi_speaker_voice_config"];
const SPEAKERS: Field = ["speakerVoiceConfigs", "speaker_voice_configs"];
const SPEECH_CONFIG: Field = ["speechConfig", "speech_config"];
const SYSTEM_INSTRUCTION: Field = ["systemInstruction", "system_instruction"];
const TOOL_RESPONSE: Field = ["toolResponse", "tool_response"];
const VOICE_CONFIG: Field = ["voiceConfig", "voice_config"];

fn fields(value: &Value, field: Field) -> impl Iterator<Item = &Value> {
    field.into_iter().filter_map(|name| value.get(name))
}

/// The elements of a repeated field. Google also accepts a lone element.
fn items(value: &Value) -> &[Value] {
    value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice)
}

fn repeated<'v>(value: &'v Value, name: &str) -> &'v [Value] {
    value.get(name).map_or(&[], items)
}

/// The request itself and the generate request that countTokens may wrap.
fn requests(body: &Value) -> impl Iterator<Item = &Value> {
    once(body).chain(fields(body, GENERATE_CONTENT_REQUEST))
}

/// `files/{id}` of a file that the Developer API stores. Cloud Storage and
/// public URLs have no owner among the upstreams.
fn file_name(uri: &str) -> Option<&str> {
    let name = match uri.strip_prefix("https://generativelanguage.googleapis.com/") {
        Some(path) => path
            .strip_prefix("v1beta/")
            .or_else(|| path.strip_prefix("v1/"))?,
        None => uri,
    };
    let id = name.strip_prefix("files/")?;
    (!id.is_empty() && !id.contains(['/', '?', '#', ':'])).then_some(name)
}

/// Custom voices and voice keys. Prebuilt voices belong to nobody.
fn custom_voices(request: &Value) -> impl Iterator<Item = &str> {
    fields(request, GENERATION_CONFIG)
        .flat_map(|config| fields(config, SPEECH_CONFIG))
        // An interaction lists one entry per speaker.
        .flat_map(items)
        .flat_map(|speech| {
            let speakers = fields(speech, MULTI_SPEAKER)
                .flat_map(|multi| fields(multi, SPEAKERS))
                .flat_map(items);
            once(speech).chain(
                once(speech)
                    .chain(speakers)
                    .flat_map(|holder| fields(holder, VOICE_CONFIG)),
            )
        })
        .filter_map(|holder| holder.get("voice")?.as_str())
        .filter(|voice| {
            ["voice_", "voicekey_"].iter().any(|prefix| {
                voice
                    .strip_prefix(prefix)
                    .is_some_and(|rest| !rest.is_empty())
            })
        })
}

pub(crate) fn names_custom_voice(body: &Value) -> bool {
    requests(body).any(|request| custom_voices(request).next().is_some())
}

impl KeyCollector<'_> {
    /// Every resource that a Gemini request or Live setup names.
    pub(super) fn gemini_references(
        &mut self,
        capability: ProviderCapability,
        body: &Value,
    ) -> Result<(), UpstreamAffinityExtractionError> {
        let reads_cache = matches!(
            capability,
            ProviderCapability::GeminiGenerateContent | ProviderCapability::GeminiCountTokens
        );
        for request in requests(body) {
            if reads_cache {
                for cache in fields(request, CACHED_CONTENT) {
                    self.reference(UpstreamAffinityKind::GeminiCachedContent, Some(cache))?;
                }
            }
            let contents = repeated(request, "contents")
                .iter()
                .chain(request.get("content"))
                .chain(fields(request, SYSTEM_INSTRUCTION));
            for content in contents {
                self.gemini_content(content)?;
            }
            for voice in custom_voices(request) {
                self.push(UpstreamAffinityKind::GeminiVoice, voice)?;
            }
        }
        for request in repeated(body, "requests") {
            if let Some(content) = request.get("content") {
                self.gemini_content(content)?;
            }
        }
        Ok(())
    }

    /// Every resource that an interaction names. Its input is text, content,
    /// a step that holds content, or a list of these.
    pub(super) fn interaction_references(
        &mut self,
        body: &Value,
    ) -> Result<(), UpstreamAffinityExtractionError> {
        if let Some(previous) = body.get("previous_interaction_id").and_then(Value::as_str) {
            self.push(UpstreamAffinityKind::GeminiInteractionId, previous)?;
        }
        for cache in fields(body, CACHED_CONTENT) {
            self.reference(UpstreamAffinityKind::GeminiCachedContent, Some(cache))?;
        }
        for step in repeated(body, "input") {
            self.interaction_file(step)?;
            let nested = match step.get("type").and_then(Value::as_str) {
                // Any other result is the function's own data.
                Some("function_result") => step
                    .get("result")
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice),
                _ => repeated(step, "content"),
            };
            for content in nested {
                self.interaction_file(content)?;
            }
        }
        for content in repeated(body, "system_instruction") {
            self.interaction_file(content)?;
        }
        for voice in custom_voices(body) {
            self.push(UpstreamAffinityKind::GeminiVoice, voice)?;
        }
        Ok(())
    }

    fn interaction_file(&mut self, content: &Value) -> Result<(), UpstreamAffinityExtractionError> {
        if matches!(
            content.get("type").and_then(Value::as_str),
            Some("image" | "audio" | "video" | "document")
        ) && let Some(name) = content
            .get("uri")
            .and_then(Value::as_str)
            .and_then(file_name)
        {
            self.push(UpstreamAffinityKind::GeminiFileId, name)?;
        }
        Ok(())
    }

    fn gemini_content(&mut self, content: &Value) -> Result<(), UpstreamAffinityExtractionError> {
        for part in repeated(content, "parts") {
            self.gemini_file(part)?;
            for response in fields(part, FUNCTION_RESPONSE) {
                self.gemini_function_response(response)?;
            }
        }
        Ok(())
    }

    fn gemini_function_response(
        &mut self,
        response: &Value,
    ) -> Result<(), UpstreamAffinityExtractionError> {
        for part in repeated(response, "parts") {
            self.gemini_file(part)?;
        }
        Ok(())
    }

    fn gemini_file(&mut self, part: &Value) -> Result<(), UpstreamAffinityExtractionError> {
        let names = fields(part, FILE_DATA)
            .flat_map(|file| fields(file, FILE_URI))
            .filter_map(|uri| file_name(uri.as_str()?));
        for name in names {
            self.push(UpstreamAffinityKind::GeminiFileId, name)?;
        }
        Ok(())
    }
}

/// Whether a frame can hold a file field, judged without parsing it.
///
/// Only a `\u` escape can hide a letter or underscore of a key. Audio frames
/// have none: base64 needs at most `\/`, and encoders that escape `+` or `=`
/// as `\u002b` or `\u003d` do not spell a letter.
fn may_name_file(frame: &[u8]) -> bool {
    const ESCAPE: &[u8] = b"\\u00";
    FILE_DATA
        .iter()
        .any(|name| contains_bytes(frame, name.as_bytes()))
        || memchr::memmem::find_iter(frame, ESCAPE).any(|start| {
            matches!(
                &frame[start + ESCAPE.len()..],
                [b'4'..=b'7', b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F', ..]
            )
        })
}

/// The files that a Live client frame after the setup names. Frames that
/// cannot hold a file field are not parsed.
pub(crate) fn live_frame_file_keys(
    frame: &[u8],
    principal_id: &str,
) -> Result<Vec<UpstreamAffinityKey>, UpstreamAffinityExtractionError> {
    if !may_name_file(frame) {
        return Ok(Vec::new());
    }
    // The provider answers a malformed frame.
    let Ok(frame) = sonic_rs::from_slice::<Value>(frame) else {
        return Ok(Vec::new());
    };
    let mut collector = KeyCollector::new(ProviderCapability::GeminiGenerateContent, principal_id);
    for content in fields(&frame, CLIENT_CONTENT) {
        for turn in repeated(content, "turns") {
            collector.gemini_content(turn)?;
        }
    }
    let instructions =
        fields(&frame, CONTEXT_UPDATE).flat_map(|update| fields(update, SYSTEM_INSTRUCTION));
    for instruction in instructions {
        collector.gemini_content(instruction)?;
    }
    let responses = fields(&frame, TOOL_RESPONSE)
        .flat_map(|tool| fields(tool, FUNCTION_RESPONSES))
        .flat_map(items);
    for response in responses {
        collector.gemini_function_response(response)?;
    }
    Ok(collector.keys)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use UpstreamAffinityKind::{
        GeminiCachedContent, GeminiFileId, GeminiInteractionId, GeminiVoice,
    };

    fn keys(capability: ProviderCapability, body: &Value) -> Vec<(UpstreamAffinityKind, [u8; 32])> {
        extract_request_affinity_keys(capability, body, "principal")
            .expect("extracts")
            .into_iter()
            .map(|key| (key.kind, key.value_sha256))
            .collect()
    }

    fn named(names: &[(UpstreamAffinityKind, &str)]) -> Vec<(UpstreamAffinityKind, [u8; 32])> {
        names
            .iter()
            .map(|(kind, name)| (*kind, Sha256::digest(name.as_bytes()).into()))
            .collect()
    }

    #[test]
    fn reads_every_reference_field_in_both_spellings() {
        let file = |id: &str| json!({"fileData": {"fileUri": format!("files/{id}")}});
        let camel = json!({
            "cachedContent": "cachedContents/a",
            "contents": [{"parts": [
                file("b"),
                {"functionResponse": {"name": "f", "parts": [file("c")]}},
            ]}],
            "systemInstruction": {"parts": [file("d")]},
            "generationConfig": {"speechConfig": {
                "voice": "voice_e",
                "voiceConfig": {"voice": "voicekey_f"},
                "multiSpeakerVoiceConfig": {"speakerVoiceConfigs": [
                    {"speaker": "g", "voiceConfig": {"voice": "voice_g"}},
                    {"speaker": "h", "voiceConfig": {"prebuiltVoiceConfig": {"voiceName": "Kore"}}},
                ]},
            }},
        });
        let mut snake = camel.to_string();
        for [camel, name] in [
            CACHED_CONTENT,
            FILE_DATA,
            FILE_URI,
            FUNCTION_RESPONSE,
            GENERATION_CONFIG,
            MULTI_SPEAKER,
            SPEAKERS,
            SPEECH_CONFIG,
            SYSTEM_INSTRUCTION,
            VOICE_CONFIG,
        ] {
            snake = snake.replace(&format!("\"{camel}\""), &format!("\"{name}\""));
        }
        let snake: Value = serde_json::from_str(&snake).expect("snake_case body");
        let expected = named(&[
            (GeminiCachedContent, "cachedContents/a"),
            (GeminiFileId, "files/b"),
            (GeminiFileId, "files/c"),
            (GeminiFileId, "files/d"),
            (GeminiVoice, "voice_e"),
            (GeminiVoice, "voicekey_f"),
            (GeminiVoice, "voice_g"),
        ]);
        for body in [camel, snake] {
            assert_eq!(
                keys(ProviderCapability::GeminiGenerateContent, &body),
                expected
            );
            assert!(names_custom_voice(&body));
            for wrapper in GENERATE_CONTENT_REQUEST {
                let wrapped = json!({ wrapper: body });
                assert_eq!(
                    keys(ProviderCapability::GeminiCountTokens, &wrapped),
                    expected
                );
            }
        }
    }

    #[test]
    fn an_interaction_names_its_history_files_cache_and_voices() {
        let audio = |id: &str| json!({"type": "audio", "uri": format!("files/{id}")});
        let body = json!({
            "model": "gemini-3.8-flash",
            "previous_interaction_id": "v1_a",
            "cached_content": "cachedContents/a",
            "input": [
                audio("a"),
                {"type": "user_input", "content": [
                    {"type": "text", "text": "files/no"},
                    {"type": "document",
                     "uri": "https://generativelanguage.googleapis.com/v1beta/files/b"},
                ]},
                {"type": "function_result", "call_id": "c", "result": [audio("c")]},
            ],
            "generation_config": {"speech_config": [
                {"speaker": "x", "voice": "voice_a"},
                {"speaker": "y", "voice": "Kore"},
            ]},
        });
        assert_eq!(
            keys(ProviderCapability::GeminiInteractions, &body),
            named(&[
                (GeminiInteractionId, "v1_a"),
                (GeminiCachedContent, "cachedContents/a"),
                (GeminiFileId, "files/a"),
                (GeminiFileId, "files/b"),
                (GeminiFileId, "files/c"),
                (GeminiVoice, "voice_a"),
            ])
        );
    }

    #[test]
    fn opaque_interaction_values_are_not_references() {
        let file = json!({"type": "image", "uri": "files/a", "id": "v1_a"});
        for input in [
            json!("files/a"),
            json!({"type": "image", "uri": "https://example.com/files/a"}),
            json!([
                {"type": "text", "text": "x", "uri": "files/a"},
                {"type": "thought", "signature": "files/a"},
                {"type": "function_call", "id": "v1_a", "arguments": file},
                {"type": "function_result", "result": {"image": file}},
                {"type": "model_output", "id": "v1_a", "content": [{"type": "text", "text": "x"}]},
            ]),
        ] {
            let body = json!({
                "input": input,
                "tools": [{"type": "function", "parameters": file}],
                "previous_interaction_id": null,
            });
            assert_eq!(
                keys(ProviderCapability::GeminiInteractions, &body),
                vec![],
                "{body}"
            );
        }
    }

    #[test]
    fn a_lone_element_stands_for_a_repeated_field() {
        let body = json!({"contents": {"parts": {"fileData": {"fileUri": "files/a"}}}});
        assert_eq!(
            keys(ProviderCapability::GeminiGenerateContent, &body),
            named(&[(GeminiFileId, "files/a")])
        );
    }

    #[test]
    fn embeddings_and_cache_creation_name_files() {
        let content = json!({"parts": [{"fileData": {"fileUri": "files/a"}}]});
        for (capability, body) in [
            (
                ProviderCapability::GeminiEmbedContent,
                json!({"content": content}),
            ),
            (
                ProviderCapability::GeminiEmbedContent,
                json!({"requests": [{"content": content}, {"content": content}]}),
            ),
            (
                ProviderCapability::GeminiCachedContentsCreate,
                json!({"contents": [content]}),
            ),
        ] {
            assert_eq!(
                keys(capability, &body),
                named(&[(GeminiFileId, "files/a")]),
                "{body}"
            );
        }
    }

    #[test]
    fn one_file_has_one_name() {
        for uri in [
            "files/abc-1",
            "https://generativelanguage.googleapis.com/v1/files/abc-1",
            "https://generativelanguage.googleapis.com/v1beta/files/abc-1",
        ] {
            assert_eq!(file_name(uri), Some("files/abc-1"), "{uri}");
        }
        for uri in [
            "",
            "files/",
            "files/a/b",
            "abc",
            "gs://bucket/files/abc",
            "https://example.com/v1beta/files/abc",
            "http://generativelanguage.googleapis.com/v1beta/files/abc",
            "https://generativelanguage.googleapis.com/files/abc",
            "https://generativelanguage.googleapis.com/v1beta/files/abc:download",
            "https://generativelanguage.googleapis.com/v1beta/files/abc?alt=media",
            "https://www.youtube.com/watch?v=files/abc",
        ] {
            assert_eq!(file_name(uri), None, "{uri}");
        }
    }

    #[test]
    fn only_frames_that_can_hold_a_file_field_are_parsed() {
        for frame in [
            r#"{"realtimeInput":{"audio":{"data":"AA\/BB+uu00\/\/=="}}}"#,
            r#"{"realtimeInput":{"audio":{"data":"AA\u002bBB\u003d\u003D"}}}"#,
            r#"{"realtimeInput":{"text":"\uc548\ub155 \"hi\"\n"}}"#,
            r#"{"realtimeInput":{"text":"\u00"#,
            r#"{"realtimeInput":{"text":"\u004"#,
        ] {
            assert!(!may_name_file(frame.as_bytes()), "{frame}");
        }
        for frame in [
            r#"{"fileData":{}}"#,
            r#"{"file_data":{}}"#,
            r#"{"file\u0044ata":{}}"#,
            r#"{"\u0066\u0069\u006C\u0065Data":{}}"#,
            r#"{"file\u005fdata":{}}"#,
            r#"{"file\u005Fdata":{}}"#,
        ] {
            assert!(may_name_file(frame.as_bytes()), "{frame}");
        }
    }

    #[test]
    fn content_is_never_searched_for_references() {
        let nested = json!({
            "cachedContent": "cachedContents/a",
            "fileData": {"fileUri": "files/a"},
            "voice": "voice_a",
        });
        let body = json!({
            "contents": [{"parts": [
                {"text": nested.to_string()},
                {"text": "files/a"},
                {"functionCall": {"name": "f", "args": nested}},
                {"functionResponse": {"name": "f", "response": nested}},
                {"inlineData": {"mimeType": "text/plain", "data": "files/a"}},
            ]}],
            "tools": [{"functionDeclarations": [{"name": "f", "parameters": nested}]}],
            "generationConfig": {
                "responseSchema": nested,
                "speechConfig": {"voiceConfig": {"voice": "Kore"}},
            },
        });
        assert!(keys(ProviderCapability::GeminiGenerateContent, &body).is_empty());
        assert!(!names_custom_voice(&body));
    }

    #[test]
    fn a_request_may_name_as_many_files_as_google_accepts() {
        let parts = |count: usize| -> Value {
            (0..count)
                .map(|index| json!({"fileData": {"fileUri": format!("files/{index}")}}))
                .collect()
        };
        let extract = |count| {
            extract_request_affinity_keys(
                ProviderCapability::GeminiGenerateContent,
                &json!({"contents": [{"parts": parts(count)}]}),
                "principal",
            )
        };
        assert_eq!(extract(3_600).expect("extracts").len(), 3_600);
        assert!(matches!(
            extract(MAX_GEMINI_AFFINITY_KEYS_PER_REQUEST + 1),
            Err(UpstreamAffinityExtractionError::TooManyKeys)
        ));
    }
}
