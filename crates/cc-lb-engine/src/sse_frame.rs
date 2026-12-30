//! Parsed view of one dispatched SSE frame (Layer 2).
//!
//! Wraps a [`cc_lb_upstream::SseFrame`] with its payload classified once:
//! JSON, the `[DONE]` sentinel, an empty `data:` payload, or invalid data.

use serde_json::Value;

/// Failure to interpret the data of a dispatched SSE event.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SseEventParseError {
    /// Non-empty data that is neither JSON nor `[DONE]`.
    InvalidData,
}

/// Classified payload of a dispatched SSE event.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SsePayload {
    /// JSON data.
    Json(Value),
    /// The `[DONE]` sentinel.
    Done,
    /// Empty or whitespace-only data.
    Empty,
    /// Non-empty data that failed to parse as JSON.
    Invalid(String),
}

/// One dispatched SSE frame with its payload parsed once.
#[derive(Clone, Debug)]
pub(crate) struct ParsedSseFrame {
    frame: cc_lb_upstream::SseFrame,
    payload: SsePayload,
    named_error: bool,
}

impl ParsedSseFrame {
    /// Classifies the frame's data.
    pub(crate) fn parse(frame: cc_lb_upstream::SseFrame) -> Self {
        let named_error = frame
            .event_type()
            .and_then(|event| std::str::from_utf8(event).ok())
            .is_some_and(|event| event.trim() == "error");
        let trimmed = frame.data().trim_ascii();
        let payload = if trimmed.is_empty() {
            SsePayload::Empty
        } else if trimmed == b"[DONE]" {
            SsePayload::Done
        } else {
            match sonic_rs::from_slice::<Value>(frame.data()) {
                Ok(value) => SsePayload::Json(value),
                Err(error) => SsePayload::Invalid(error.to_string()),
            }
        };
        Self {
            frame,
            payload,
            named_error,
        }
    }

    /// Parses the first dispatched event in `raw`, if any.
    #[cfg(test)]
    pub(crate) fn parse_raw_event(raw: &[u8]) -> Option<Self> {
        let (frames, _rest) = cc_lb_upstream::decode_sse_events(raw);
        frames.into_iter().next().map(Self::parse)
    }

    /// Underlying decoded frame.
    pub(crate) fn frame(&self) -> &cc_lb_upstream::SseFrame {
        &self.frame
    }

    /// The `event:` field, if present.
    pub(crate) fn event_name(&self) -> Option<&[u8]> {
        self.frame.event_type()
    }

    /// The JSON `type` field, falling back to the `event:` field.
    pub(crate) fn event_type(&self) -> Option<&str> {
        if let SsePayload::Json(value) = &self.payload
            && let Some(kind) = value.get("type").and_then(Value::as_str)
        {
            return Some(kind);
        }
        self.event_name()
            .and_then(|name| std::str::from_utf8(name).ok())
    }

    /// The JSON `event_type` field of an Interactions API event, falling back
    /// to the `event:` field.
    pub(crate) fn interaction_event_type(&self) -> Option<&str> {
        if let SsePayload::Json(value) = &self.payload
            && let Some(kind) = value.get("event_type").and_then(Value::as_str)
        {
            return Some(kind);
        }
        self.event_name()
            .and_then(|name| std::str::from_utf8(name).ok())
    }

    /// The outcome of a finished interaction: whether the provider reports it
    /// as failed. `None` for every other event. `[DONE]` proves nothing.
    pub(crate) fn finished_interaction_failed(&self) -> Option<bool> {
        let SsePayload::Json(value) = &self.payload else {
            return None;
        };
        if self.interaction_event_type() != Some("interaction.completed") {
            return None;
        }
        let interaction = value.get("interaction")?.as_object()?;
        Some(interaction.get("status").and_then(Value::as_str) == Some("failed"))
    }

    /// JSON value, `None` for `[DONE]`/empty data, error for invalid data.
    pub(crate) fn value(&self) -> Result<Option<&Value>, SseEventParseError> {
        match &self.payload {
            SsePayload::Json(value) => Ok(Some(value)),
            SsePayload::Done | SsePayload::Empty => Ok(None),
            SsePayload::Invalid(_) => Err(SseEventParseError::InvalidData),
        }
    }

    /// Classified payload.
    pub(crate) fn payload(&self) -> &SsePayload {
        &self.payload
    }

    /// The payload is the `[DONE]` sentinel.
    pub(crate) fn is_done(&self) -> bool {
        matches!(self.payload, SsePayload::Done)
    }

    /// The frame carries `event: error`.
    pub(crate) fn is_named_error(&self) -> bool {
        self.named_error
    }

    /// Every chat choice in the payload carries a `finish_reason`.
    pub(crate) fn has_finished_choices(&self) -> bool {
        let SsePayload::Json(value) = &self.payload else {
            return false;
        };
        value
            .get("choices")
            .and_then(Value::as_array)
            .is_some_and(|choices| {
                !choices.is_empty()
                    && choices.iter().all(|choice| {
                        choice
                            .get("finish_reason")
                            .and_then(Value::as_str)
                            .is_some()
                    })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(raw: &str) -> ParsedSseFrame {
        ParsedSseFrame::parse_raw_event(raw.as_bytes()).expect("dispatched event")
    }

    #[test]
    fn json_payload() {
        let frame = parse("event: response.created\ndata: {\"type\":\"response.created\"}\n\n");
        assert!(matches!(frame.payload(), SsePayload::Json(_)));
        assert_eq!(
            frame.value().expect("valid").and_then(|v| v.get("type")),
            Some(&serde_json::json!("response.created"))
        );
        assert_eq!(frame.event_type(), Some("response.created"));
        assert!(!frame.is_named_error());
    }

    #[test]
    fn done_with_trailing_whitespace() {
        let frame = parse("data: [DONE] \t\n\n");
        assert!(frame.is_done());
        assert_eq!(frame.value(), Ok(None));
    }

    #[test]
    fn empty_and_whitespace_data_are_empty() {
        for raw in ["data:\n\n", "data:   \n\n"] {
            let frame = parse(raw);
            assert_eq!(frame.payload(), &SsePayload::Empty);
            assert_eq!(frame.value(), Ok(None));
        }
    }

    #[test]
    fn malformed_json_is_invalid() {
        let frame = parse("data: {not json\n\n");
        assert!(matches!(frame.payload(), SsePayload::Invalid(_)));
        assert_eq!(frame.value(), Err(SseEventParseError::InvalidData));
    }

    #[test]
    fn named_error_and_event_name_fallback() {
        let frame = parse("event: error\ndata: [DONE]\n\n");
        assert!(frame.is_named_error());
        assert_eq!(frame.event_type(), Some("error"));
        assert_eq!(frame.event_name(), Some(&b"error"[..]));
    }

    #[test]
    fn finished_choices() {
        let frame = parse("data: {\"choices\":[{\"index\":0,\"finish_reason\":\"stop\"}]}\n\n");
        assert!(frame.has_finished_choices());
        let frame = parse("data: {\"choices\":[{\"index\":0,\"finish_reason\":null}]}\n\n");
        assert!(!frame.has_finished_choices());
    }

    #[test]
    fn no_dispatched_event() {
        assert!(ParsedSseFrame::parse_raw_event(b": keepalive\n\n").is_none());
    }
}
