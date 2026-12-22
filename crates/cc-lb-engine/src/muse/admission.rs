//! Upper bounds for Muse operations billed per media unit instead of per token.

use cc_lb_control::api_keys::limit_engine::JobAdmission;
use cc_lb_lifecycle::MediaUsage;
use serde_json::Value;

use crate::provider_capability::ProviderCapability;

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
            audio_seconds: self.audio_seconds,
            session_seconds: self.session_seconds,
            segmented_images: self.segmented_images,
            segmented_frames: self.segmented_frames,
            ..MediaUsage::default()
        }
    }
}

/// How a background Response is admitted. `None` for any other request.
///
/// The creating key is charged by this estimate alone, so input that Meta adds
/// to the body counts as a full context window.
pub(crate) fn background_admission(body: &Value) -> Option<JobAdmission> {
    if body.get("background").and_then(Value::as_bool) != Some(true) {
        return None;
    }
    let window =
        i64::try_from(cc_lb_pricing::OPAQUE_CACHE_WORST_CASE_INPUT_TOKENS).unwrap_or(i64::MAX);
    let max_input = if uses_hosted_tools(body) {
        // The model reads its whole context again after each call. Without a
        // call limit there is no bound, and no token limit can fit the job.
        Some(
            body.get("max_tool_calls")
                .and_then(Value::as_i64)
                .map_or(i64::MAX, |calls| {
                    calls.max(0).saturating_add(1).saturating_mul(window)
                }),
        )
    } else {
        has_unsized_input(body).then_some(window)
    };
    Some(JobAdmission { max_input })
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
        .into_iter()
        .flatten()
        .any(|tool| {
            !matches!(
                tool.get("type").and_then(Value::as_str),
                Some("function" | "custom" | "computer" | "tool_search")
            )
        })
}

/// Whether Meta adds input whose size the body does not show: stored history
/// and items, or a file, audio clip or video named by ID or URL.
fn has_unsized_input(body: &Value) -> bool {
    let present = |name: &str| body.get(name).is_some_and(|value| !value.is_null());
    present("previous_response_id")
        || present("conversation")
        || present("prompt")
        || body
            .get("input")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|item| {
                let counts_output_images = matches!(
                    item.get("type").and_then(Value::as_str),
                    Some("function_call_output" | "custom_tool_call_output")
                );
                super::references::is_item_reference(item)
                    || has_unsized_part(item.get("content"), true)
                    || has_unsized_part(item.get("output"), counts_output_images)
            })
}

/// `counts_images` tells whether the input estimate already charges each image
/// its documented ceiling, however it is supplied.
fn has_unsized_part(parts: Option<&Value>, counts_images: bool) -> bool {
    let is_unsized = |part: &Value| {
        if counts_images && part.get("type").and_then(Value::as_str) == Some("input_image") {
            return false;
        }
        part.get("file_id").is_some_and(|id| !id.is_null())
            || ["file_url", "audio_url", "video_url", "image_url"]
                .iter()
                .filter_map(|name| part.get(*name)?.as_str())
                .any(|url| {
                    !url.get(..5)
                        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
                })
    };
    match parts {
        Some(Value::Array(parts)) => parts.iter().any(is_unsized),
        Some(part @ Value::Object(_)) => is_unsized(part),
        _ => false,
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
    fn background_input_that_the_body_does_not_size_counts_as_a_full_window() {
        const WINDOW: i64 = 1_048_576;
        let content = |part: Value| json!({"input": [{"role": "user", "content": [part]}]});
        for (extra, max_input) in [
            (json!({"input": "hi"}), None),
            (json!({"previous_response_id": null}), None),
            (json!({"previous_response_id": "resp_1"}), Some(WINDOW)),
            (json!({"conversation": {"id": "conv_1"}}), Some(WINDOW)),
            (
                json!({"input": [{"type": "item_reference", "id": "msg_1"}]}),
                Some(WINDOW),
            ),
            (
                content(json!({"type": "input_file", "file_id": "file-1"})),
                Some(WINDOW),
            ),
            (
                content(json!({"type": "input_video", "video_url": "https://example.com/a"})),
                Some(WINDOW),
            ),
            (
                content(json!({"type": "input_video", "video_url": "data:video/mp4;base64,AA"})),
                None,
            ),
            // The estimate already charges every image its ceiling.
            (
                content(json!({"type": "input_image", "file_id": "file-1"})),
                None,
            ),
            (
                json!({"input": [{"type": "computer_call_output", "output": {
                    "type": "computer_screenshot", "file_id": "file-1"
                }}]}),
                Some(WINDOW),
            ),
            (json!({"tools": [{"type": "function"}]}), None),
            (json!({"tools": [{"type": "web_search"}]}), Some(i64::MAX)),
            (
                json!({"tools": [{"type": "web_search"}], "max_tool_calls": 2}),
                Some(3 * WINDOW),
            ),
        ] {
            let mut body = json!({"model": "muse-spark-1.3", "background": true});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert_eq!(
                background_admission(&body),
                Some(JobAdmission { max_input }),
                "{body}"
            );
            body["background"] = json!(false);
            assert_eq!(background_admission(&body), None, "{body}");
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
