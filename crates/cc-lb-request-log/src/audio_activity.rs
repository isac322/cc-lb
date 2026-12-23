use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::RequestEventKind;

/// What a Gemini request used audio for.
///
/// Sits beside [`RequestEventKind`], which keeps naming the endpoint. `None`
/// on a row means no audio was observed, not that audio was ruled out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioActivity {
    /// Spoken conversation over the Live API.
    Live,
    /// Speech to text with a transcription model.
    Transcription,
    /// Speech to translated speech with a Live translation model.
    Translation,
    /// Generated speech over HTTP.
    SpeechSynthesis,
    /// Audio given as input to a general model over HTTP.
    Understanding,
}

/// Facts a finished or running request offers for classification.
#[derive(Debug, Clone, Copy, Default)]
pub struct AudioEvidence<'a> {
    pub model: Option<&'a str>,
    pub live: bool,
    /// Audio tokens reported in the prompt, cache or tool results.
    pub consumed_audio: bool,
    /// Audio tokens reported in the output.
    pub produced_audio: bool,
}

impl AudioActivity {
    /// Endpoint kinds whose rows can carry an activity.
    pub const CARRIER_KINDS: [RequestEventKind; 3] = [
        RequestEventKind::GeminiGenerateContent,
        RequestEventKind::ChatCompletions,
        RequestEventKind::Embeddings,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Transcription => "transcription",
            Self::Translation => "translation",
            Self::SpeechSynthesis => "speech_synthesis",
            Self::Understanding => "understanding",
        }
    }

    /// Classify a request already known to be served by Gemini.
    ///
    /// Single-purpose audio models classify by name, so a session that fails
    /// before reporting usage is still found. Everything else needs reported
    /// audio tokens: a text-only Live session is not audio traffic.
    pub fn classify(evidence: AudioEvidence<'_>) -> Option<Self> {
        let names = |segment: &str| {
            evidence.model.is_some_and(|model| {
                model
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|part| part.eq_ignore_ascii_case(segment))
            })
        };
        if names("transcribe") {
            return Some(Self::Transcription);
        }
        if names("translate") && (evidence.live || names("live")) {
            return Some(Self::Translation);
        }
        if names("tts") {
            return Some(Self::SpeechSynthesis);
        }
        match (
            evidence.live,
            evidence.produced_audio,
            evidence.consumed_audio,
        ) {
            (_, false, false) => None,
            (true, _, _) => Some(Self::Live),
            (false, true, _) => Some(Self::SpeechSynthesis),
            (false, false, true) => Some(Self::Understanding),
        }
    }
}

impl fmt::Display for AudioActivity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseAudioActivityError(pub String);

impl fmt::Display for ParseAudioActivityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown audio activity: {:?}", self.0)
    }
}

impl std::error::Error for ParseAudioActivityError {}

impl FromStr for AudioActivity {
    type Err = ParseAudioActivityError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "live" => Ok(Self::Live),
            "transcription" => Ok(Self::Transcription),
            "translation" => Ok(Self::Translation),
            "speech_synthesis" => Ok(Self::SpeechSynthesis),
            "understanding" => Ok(Self::Understanding),
            other => Err(ParseAudioActivityError(other.to_owned())),
        }
    }
}

/// Whether a row passes an `event_kind` filter set.
///
/// `audio` also selects Gemini rows with an audio activity, so audio traffic
/// is found whichever endpoint family carried it.
pub fn matches_event_kinds(
    kinds: &[RequestEventKind],
    source_kind: Option<&str>,
    event_kind: Option<RequestEventKind>,
    audio_activity: Option<AudioActivity>,
) -> bool {
    let effective = RequestEventKind::effective(source_kind, event_kind);
    kinds.contains(&effective)
        || (audio_activity.is_some()
            && AudioActivity::CARRIER_KINDS.contains(&effective)
            && kinds.contains(&RequestEventKind::Audio))
}

/// Whether an `event_kind` set needs the extra audio-activity predicate.
/// Sets that already name every carrier kind select those rows anyway.
pub fn selects_audio_activity(kinds: &[RequestEventKind]) -> bool {
    kinds.contains(&RequestEventKind::Audio)
        && !AudioActivity::CARRIER_KINDS
            .iter()
            .all(|carrier| kinds.contains(carrier))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_gemini_sessions_classify_by_purpose() {
        let evidence = |model, live, consumed_audio, produced_audio| AudioEvidence {
            model: Some(model),
            live,
            consumed_audio,
            produced_audio,
        };
        for (evidence, expected) in [
            (
                evidence("gemini-3.5-transcribe-live", true, false, false),
                Some(AudioActivity::Transcription),
            ),
            (
                evidence("gemini-transcribe-live-1", true, true, false),
                Some(AudioActivity::Transcription),
            ),
            (
                evidence("gemini-3.5-transcribe", false, true, false),
                Some(AudioActivity::Transcription),
            ),
            (
                evidence("models/gemini-4-live-translate", true, true, true),
                Some(AudioActivity::Translation),
            ),
            (
                evidence("gemini-3.8-flash-tts", false, false, true),
                Some(AudioActivity::SpeechSynthesis),
            ),
            (
                evidence("gemini-3.8-live", true, false, true),
                Some(AudioActivity::Live),
            ),
            (evidence("gemini-3.8-live", true, false, false), None),
            (
                evidence("gemini-3.8-flash", false, true, false),
                Some(AudioActivity::Understanding),
            ),
            (evidence("gemini-3.8-flash", false, false, false), None),
        ] {
            assert_eq!(AudioActivity::classify(evidence), expected, "{evidence:?}");
        }
    }

    #[test]
    fn audio_filter_adds_gemini_audio_without_widening_other_kinds() {
        use RequestEventKind::{Audio, GeminiGenerateContent, Messages};
        let live = Some(AudioActivity::Live);
        let gemini = Some(GeminiGenerateContent);
        assert!(matches_event_kinds(&[Audio], None, gemini, live));
        assert!(matches_event_kinds(
            &[GeminiGenerateContent],
            None,
            gemini,
            live
        ));
        assert!(!matches_event_kinds(&[Audio], None, gemini, None));
        assert!(!matches_event_kinds(&[Messages], None, gemini, live));
        assert!(!matches_event_kinds(
            &[Audio],
            Some("renewal"),
            gemini,
            live
        ));
    }
}
