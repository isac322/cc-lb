use serde::{Deserialize, Serialize};

/// Usage billed in units other than tokens.
///
/// `None` means the provider did not report the unit; `Some(0)` is an
/// explicitly reported zero. Pricing depends on the difference.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaUsage {
    /// Final images returned, excluding partial previews.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_video_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_video_seconds: Option<f64>,
    /// Transcribed audio in seconds, as the provider bills it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_seconds: Option<f64>,
    /// Wall-clock time a realtime voice session was connected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segmented_images: Option<u64>,
    /// Billed segmentation frames, with the provider minimum already applied.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segmented_frames: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_search_queries: Option<u64>,
    /// The session delegated work to a model that is billed separately and
    /// whose usage is not included here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegated: Option<bool>,
}

impl MediaUsage {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[cfg(test)]
mod tests {
    use super::MediaUsage;

    #[test]
    fn unreported_units_stay_distinct_from_zero() {
        let usage: MediaUsage =
            serde_json::from_str(r#"{"images":0,"output_video_seconds":5.5}"#).unwrap();
        assert_eq!(usage.images, Some(0));
        assert_eq!(usage.output_video_seconds, Some(5.5));
        assert_eq!(usage.audio_seconds, None);
        assert_eq!(
            serde_json::to_string(&usage).unwrap(),
            r#"{"images":0,"output_video_seconds":5.5}"#
        );
        assert!(!usage.is_empty());
        assert!(MediaUsage::default().is_empty());
    }
}
