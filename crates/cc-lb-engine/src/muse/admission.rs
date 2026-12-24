//! Upper bounds for Muse operations billed per media unit instead of per token.

use cc_lb_control::api_keys::limit_engine::JobInput;
use cc_lb_lifecycle::MediaUsage;
use serde_json::Value;

use crate::provider_capability::ProviderCapability;
use crate::provider_image_tokens::muse_image_tokens;

/// Longest clip a generation request can produce.
const MAX_OUTPUT_VIDEO_SECONDS: u64 = 30;
/// Combined length accepted for `reference_videos`.
const MAX_REFERENCE_VIDEO_SECONDS: u64 = 30;
/// `previous_video` must be shorter than this.
const MAX_PREVIOUS_VIDEO_SECONDS: u64 = 65;
/// Longest audio file accepted by `/v1/asr/transcribe`.
const MAX_TRANSCRIBE_SECONDS: u64 = 600;
/// Longest realtime transcription or voice session.
const MAX_REALTIME_SECONDS: u64 = 3_600;
/// Most video frames one segmentation request can process.
const MAX_SEGMENTED_FRAMES: u64 = 15_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct MediaAdmission {
    images: Option<u64>,
    output_video_seconds: Option<u64>,
    input_video_seconds: Option<u64>,
    audio_seconds: Option<u64>,
    session_seconds: Option<u64>,
    segmented_images: Option<u64>,
    segmented_frames: Option<u64>,
}

impl MediaAdmission {
    /// Returns the largest billable quantity this request can produce, or
    /// `None` when the operation is billed by tokens or has no published price.
    pub(crate) fn from_request(
        capability: ProviderCapability,
        model: &str,
        body: Option<&Value>,
    ) -> Option<Self> {
        match capability {
            ProviderCapability::MuseImages => Some(Self {
                images: Some(
                    body.and_then(|body| body.get("n"))
                        .and_then(Value::as_u64)
                        .unwrap_or(1),
                ),
                ..Self::default()
            }),
            ProviderCapability::MuseVideos => {
                let body = body?;
                let input = if has_items(body, "reference_videos") {
                    MAX_REFERENCE_VIDEO_SECONDS
                } else {
                    0
                } + if body.get("previous_video").is_some_and(|v| !v.is_null()) {
                    MAX_PREVIOUS_VIDEO_SECONDS
                } else {
                    0
                };
                Some(Self {
                    output_video_seconds: Some(
                        body.get("duration")
                            .and_then(Value::as_u64)
                            .unwrap_or(MAX_OUTPUT_VIDEO_SECONDS),
                    ),
                    input_video_seconds: Some(input),
                    ..Self::default()
                })
            }
            ProviderCapability::MuseTranscribe if model.starts_with("muse-realtime-voice") => {
                Some(Self {
                    session_seconds: Some(MAX_REALTIME_SECONDS),
                    ..Self::default()
                })
            }
            ProviderCapability::MuseTranscribe => {
                let realtime = body
                    .and_then(|body| body.get("stream"))
                    .and_then(Value::as_bool)
                    == Some(true);
                Some(Self {
                    audio_seconds: Some(if realtime {
                        MAX_REALTIME_SECONDS
                    } else {
                        MAX_TRANSCRIBE_SECONDS
                    }),
                    ..Self::default()
                })
            }
            ProviderCapability::MuseResponses if model.starts_with("sam-") => {
                Some(if contains_input_video(body) {
                    Self {
                        segmented_frames: Some(MAX_SEGMENTED_FRAMES),
                        ..Self::default()
                    }
                } else {
                    Self {
                        segmented_images: Some(1),
                        ..Self::default()
                    }
                })
            }
            ProviderCapability::MuseResponses if model.starts_with("muse-image-") => Some(Self {
                images: Some(1),
                ..Self::default()
            }),
            _ => None,
        }
    }

    pub(crate) fn usage(self) -> MediaUsage {
        MediaUsage {
            images: self.images,
            output_video_seconds: self.output_video_seconds.map(|seconds| seconds as f64),
            input_video_seconds: self.input_video_seconds.map(|seconds| seconds as f64),
            audio_seconds: self.audio_seconds.map(|seconds| seconds as f64),
            session_seconds: self.session_seconds,
            segmented_images: self.segmented_images,
            segmented_frames: self.segmented_frames,
            ..MediaUsage::default()
        }
    }
}

/// Prompt formatting that Meta adds to every request and counts as input.
/// Its media-understanding guide reports about 110 tokens for a short request.
const PROMPT_OVERHEAD_TOKENS: u64 = 110;

/// The input a background Response is admitted for. `None` for other requests.
///
/// The creating key is charged by this alone, so it is an upper bound and never
/// below `estimate`, the ordinary body estimate.
pub(crate) fn background_input(body: &Value, body_len: usize, estimate: i64) -> Option<JobInput> {
    const WINDOW: u64 = cc_lb_pricing::OPAQUE_CACHE_WORST_CASE_INPUT_TOKENS;
    if body.get("background").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let tokens = if uses_hosted_tools(body) {
        // The model reads its whole context again after each call.
        body.get("max_tool_calls")
            .and_then(Value::as_u64)
            .and_then(|calls| calls.checked_add(1)?.checked_mul(WINDOW))
    } else {
        Some(inline_input_bound(body, body_len).map_or(WINDOW, |bound| {
            bound.max(estimate.unsigned_abs()).min(WINDOW)
        }))
    };
    Some(
        tokens
            .and_then(|tokens| i64::try_from(tokens).ok())
            .map_or(JobInput::Unbounded, JobInput::AtMost),
    )
}

/// Whether a background Response can cost more than any estimate.
///
/// Tools that Meta runs feed their results back to the model and can add their
/// own fees, as often as the model decides.
pub(crate) fn is_unbounded_background(body: &Value) -> bool {
    body.get("background").and_then(Value::as_bool) == Some(true)
        && (body
            .get("max_output_tokens")
            .and_then(Value::as_u64)
            .is_none()
            || uses_hosted_tools(body))
}

fn uses_hosted_tools(body: &Value) -> bool {
    body.get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.iter().all(runs_on_client))
}

/// Whether the client answers every call of `tool`. Meta answers the others
/// itself and lets the model continue. An unknown tool counts as Meta's.
fn runs_on_client(tool: &Value) -> bool {
    match tool.get("type").and_then(Value::as_str) {
        Some("function" | "custom" | "computer") => true,
        // Hosted unless the request says otherwise.
        Some("tool_search") => tool.get("execution").and_then(Value::as_str) == Some("client"),
        Some("namespace") => tool
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| tools.iter().all(runs_on_client)),
        _ => false,
    }
}

/// Most input tokens of a body that shows all of its input, or `None` when it
/// does not: stored history or items, and files, audio or video in any form.
///
/// Text takes at most one token per byte. An image has its own ceiling, which
/// replaces the bytes of its URL or inline data.
fn inline_input_bound(body: &Value, body_len: usize) -> Option<u64> {
    let present = |name: &str| body.get(name).is_some_and(|value| !value.is_null());
    if present("previous_response_id") || present("conversation") || present("prompt") {
        return None;
    }
    let mut text_bytes = body_len;
    let mut image_tokens = 0_u64;
    let items = body.get("input").and_then(Value::as_array);
    for item in items.into_iter().flatten() {
        if !shows_its_input(item) {
            return None;
        }
        for field in ["content", "output"] {
            let parts = match item.get(field) {
                Some(Value::Array(parts)) => parts.as_slice(),
                Some(part @ Value::Object(_)) => std::slice::from_ref(part),
                _ => continue,
            };
            for part in parts {
                match part.get("type").and_then(Value::as_str) {
                    Some(
                        "input_text" | "output_text" | "refusal" | "reasoning_text"
                        | "summary_text",
                    ) => {}
                    Some("input_image" | "computer_screenshot") => {
                        let url = part.get("image_url").and_then(Value::as_str);
                        text_bytes = text_bytes.saturating_sub(url.map_or(0, str::len));
                        image_tokens = image_tokens.saturating_add(muse_image_tokens());
                    }
                    _ => return None,
                }
            }
        }
    }
    Some(
        (text_bytes as u64)
            .saturating_add(image_tokens)
            .saturating_add(PROMPT_OVERHEAD_TOKENS),
    )
}

/// Whether `item` holds everything the model reads from it. Meta may add to
/// any other item, such as a replayed search without its results.
fn shows_its_input(item: &Value) -> bool {
    match item.get("type").and_then(Value::as_str) {
        None => !super::references::is_item_reference(item),
        Some(
            "message"
            | "function_call"
            | "function_call_output"
            | "custom_tool_call"
            | "custom_tool_call_output"
            | "computer_call"
            | "computer_call_output"
            | "tool_search_call"
            | "tool_search_output",
        ) => true,
        Some("reasoning") => item.get("encrypted_content").is_some_and(Value::is_string),
        Some(_) => false,
    }
}

fn has_items(body: &Value, name: &str) -> bool {
    body.get(name)
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty())
}

fn contains_input_video(body: Option<&Value>) -> bool {
    body.and_then(|body| body.get("input"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| item.get("content").and_then(Value::as_array))
        .flatten()
        .any(|part| part.get("type").and_then(Value::as_str) == Some("input_video"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn background_input_is_an_upper_bound() {
        const WINDOW: JobInput = JobInput::AtMost(1_048_576);
        const LEN: usize = 10_000;
        const TEXT: JobInput = JobInput::AtMost(10_110);
        const IMAGE: JobInput = JobInput::AtMost(10_110 + 73_800);
        let content = |part: Value| json!({"input": [{"role": "user", "content": [part]}]});
        for (extra, input) in [
            (json!({"input": "hi"}), TEXT),
            (content(json!({"type": "input_text", "text": "hi"})), TEXT),
            (json!({"previous_response_id": null}), TEXT),
            (json!({"previous_response_id": "resp_1"}), WINDOW),
            (json!({"conversation": {"id": "conv_1"}}), WINDOW),
            (
                json!({"input": [{"type": "item_reference", "id": "msg_1"}]}),
                WINDOW,
            ),
            (json!({"input": [{"id": "msg_1"}]}), WINDOW),
            (
                json!({"input": [{"type": "web_search_call", "id": "ws_1"}]}),
                WINDOW,
            ),
            (
                json!({"input": [{"type": "reasoning", "id": "rs_1", "summary": []}]}),
                WINDOW,
            ),
            (
                json!({"input": [{"type": "reasoning", "encrypted_content": "e"}]}),
                TEXT,
            ),
            (
                content(json!({"type": "input_file", "file_id": "file-1"})),
                WINDOW,
            ),
            (
                content(json!({"type": "input_file", "file_data": "AA"})),
                WINDOW,
            ),
            (
                content(json!({"type": "input_video", "video_url": "data:video/mp4;base64,AA"})),
                WINDOW,
            ),
            (content(json!({"type": "input_audio"})), WINDOW),
            (
                content(json!({"type": "input_image", "file_id": "file-1"})),
                IMAGE,
            ),
            // The ceiling replaces the bytes of the inline image.
            (
                content(json!({"type": "input_image", "image_url": "x".repeat(1_000)})),
                JobInput::AtMost(9_110 + 73_800),
            ),
            (
                json!({"input": [{"type": "computer_call_output", "output": {
                    "type": "computer_screenshot", "file_id": "file-1"
                }}]}),
                IMAGE,
            ),
            (json!({"tools": [{"type": "function"}]}), TEXT),
            (
                json!({"tools": [{"type": "web_search"}]}),
                JobInput::Unbounded,
            ),
            (
                json!({"tools": [{"type": "web_search"}], "max_tool_calls": i64::MAX}),
                JobInput::Unbounded,
            ),
            (
                json!({"tools": [{"type": "tool_search"}]}),
                JobInput::Unbounded,
            ),
            (
                json!({"tools": [{"type": "tool_search", "execution": "client"}]}),
                TEXT,
            ),
            (
                json!({"tools": [{"type": "namespace", "tools": [{"type": "function"}]}]}),
                TEXT,
            ),
            (
                json!({"tools": [{"type": "namespace", "tools": [{"type": "web_search"}]}]}),
                JobInput::Unbounded,
            ),
            (
                json!({"tools": [{"type": "new_tool"}]}),
                JobInput::Unbounded,
            ),
            (
                json!({"tools": [{"type": "web_search"}], "max_tool_calls": 2}),
                JobInput::AtMost(3 * 1_048_576),
            ),
        ] {
            let mut body = json!({"model": "muse-spark-1.3", "background": true});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert_eq!(background_input(&body, LEN, 4_000), Some(input), "{body}");
            body["background"] = json!(false);
            assert_eq!(background_input(&body, LEN, 4_000), None, "{body}");
        }
        let body = json!({"background": true, "input": "hi"});
        for (len, input) in [(40, JobInput::AtMost(4_000)), (2_000_000, WINDOW)] {
            assert_eq!(background_input(&body, len, 4_000), Some(input));
        }
    }

    #[test]
    fn background_estimate_needs_an_output_cap_and_client_run_tools() {
        for (extra, unbounded) in [
            (json!({}), true),
            (json!({"max_output_tokens": 100}), false),
            (
                json!({"max_output_tokens": 100, "tools": [{"type": "function"}]}),
                false,
            ),
            (
                json!({"max_output_tokens": 100, "tools": [{"type": "web_search"}]}),
                true,
            ),
            (json!({"background": false}), false),
        ] {
            let mut body = json!({"model": "muse-spark-1.3", "background": true});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert_eq!(is_unbounded_background(&body), unbounded, "{body}");
        }
    }

    #[test]
    fn media_admission_bounds_each_billing_unit() {
        let usage = |capability, model, body: Value| {
            MediaAdmission::from_request(capability, model, Some(&body)).map(MediaAdmission::usage)
        };
        assert_eq!(
            usage(
                ProviderCapability::MuseImages,
                "muse-image-2.0",
                json!({"n": 4})
            )
            .and_then(|usage| usage.images),
            Some(4)
        );
        let video = usage(
            ProviderCapability::MuseVideos,
            "muse-video-2.0",
            json!({"duration": "auto", "reference_videos": [{"video_id": "v"}]}),
        )
        .expect("video is billed per second");
        assert_eq!(video.output_video_seconds, Some(30.0));
        assert_eq!(video.input_video_seconds, Some(30.0));
        let sam = usage(
            ProviderCapability::MuseResponses,
            "sam-3.1",
            json!({"input": [{"content": [{"type": "input_video", "file_id": "f"}]}]}),
        )
        .expect("segmentation is billed per frame");
        assert_eq!(sam.segmented_frames, Some(15_000));
        assert_eq!(
            usage(
                ProviderCapability::MuseResponses,
                "muse-spark-1.3",
                json!({"input": "hi"})
            ),
            None
        );
    }
}
