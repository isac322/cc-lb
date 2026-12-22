//! Upper bounds for Muse operations billed per media unit instead of per token.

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

/// Whether a background Response can cost more than its body shows.
///
/// Tools that Meta runs feed their results back to the model and can add their
/// own fees, as often as the model decides.
pub(crate) fn is_unbounded_background(body: &Value) -> bool {
    body.get("background").and_then(Value::as_bool) == Some(true)
        && (body
            .get("max_output_tokens")
            .and_then(Value::as_u64)
            .is_none()
            || body
                .get("tools")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|tool| {
                    !matches!(
                        tool.get("type").and_then(Value::as_str),
                        Some("function" | "custom" | "computer" | "tool_search")
                    )
                }))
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
