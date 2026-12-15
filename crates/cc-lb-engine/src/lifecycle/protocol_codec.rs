//! Protocol codec (Layer 3): per-frame client protocol translation.
//!
//! Consumes decoded SSE blocks and decides, per block, whether the upstream
//! bytes pass through, are replaced with translated bytes, become a
//! canonical keepalive comment, or are dropped.

use bytes::Bytes;
use cc_lb_upstream::{ResponseTransformError, SseEvent};
use serde_json::json;

use super::compat_request::{CompatResponseKind, CompatResponsePlan};
use crate::openai_compat::chat::{
    ChatPlan, ChatStreamTranslator, failure_sse_event, json_sse_event, new_identity, usage_chunk,
};
use crate::response_transform::format_sse_events;
use crate::sse_frame::{ParsedSseFrame, SsePayload};

/// Canonical SSE keepalive comment emitted by translating codecs.
pub(crate) const CANONICAL_KEEPALIVE_COMMENT: Bytes = Bytes::from_static(b":\n\n");

/// What to emit downstream for one decoded block.
#[derive(Debug, PartialEq)]
pub(crate) enum ProtocolCodecOutput {
    /// Forward the upstream bytes unchanged (only valid for `Identity` or `ResponsesNormalize` pass-through).
    Passthrough,
    /// Emit protocol-translated SSE bytes (commits `transformed_output_started`).
    Emit(Bytes),
    /// Emit a canonical keepalive comment (`:\n\n`) without committing `transformed_output_started`.
    Keepalive(Bytes),
    /// Drop the frame without emitting bytes.
    Drop,
}

/// Per-request client protocol translation state.
pub(crate) enum ProtocolCodec {
    /// Upstream protocol is the client protocol.
    Identity,
    /// Responses stream with public-surface normalization.
    ResponsesNormalize {
        echo_metadata: Option<serde_json::Value>,
    },
    /// Responses stream translated to Chat Completions chunks.
    ChatFromResponses {
        plan: Box<ChatPlan>,
        translator: Box<ChatStreamTranslator>,
        finalized: bool,
    },
}

impl ProtocolCodec {
    /// Selects the codec for a compatibility response plan.
    pub(crate) fn from_compat_plan(plan: Option<&CompatResponsePlan>) -> Self {
        match plan.map(|plan| &plan.kind) {
            Some(CompatResponseKind::Chat { plan }) if plan.stream => {
                let (completion_id, created) = new_identity();
                let translator = ChatStreamTranslator::new(plan, completion_id, created, 0);
                Self::ChatFromResponses {
                    plan: Box::new(plan.clone()),
                    translator: Box::new(translator),
                    finalized: false,
                }
            }
            Some(CompatResponseKind::ResponsesStream { echo_metadata }) => {
                Self::ResponsesNormalize {
                    echo_metadata: echo_metadata.clone(),
                }
            }
            _ => Self::Identity,
        }
    }

    /// Upstream protocol is forwarded unchanged.
    pub(crate) fn is_identity(&self) -> bool {
        matches!(self, Self::Identity)
    }

    /// Raw upstream bytes may be forwarded when decoding fails.
    pub(crate) fn allows_raw_fail_open(&self) -> bool {
        self.is_identity()
    }

    /// The client stream is complete; the upstream body can be closed.
    pub(crate) fn should_stop_upstream(&self) -> bool {
        match self {
            Self::ChatFromResponses { finalized, .. } => *finalized,
            Self::Identity | Self::ResponsesNormalize { .. } => false,
        }
    }

    /// Handles a block that dispatches no event (comment, blank, fields without data).
    pub(crate) fn on_non_dispatch(
        &self,
        _block: &cc_lb_upstream::NonDispatchBlock,
    ) -> ProtocolCodecOutput {
        match self {
            Self::Identity => ProtocolCodecOutput::Passthrough,
            Self::ResponsesNormalize { .. } => {
                ProtocolCodecOutput::Keepalive(CANONICAL_KEEPALIVE_COMMENT)
            }
            Self::ChatFromResponses { finalized, .. } => {
                if *finalized {
                    ProtocolCodecOutput::Drop
                } else {
                    ProtocolCodecOutput::Keepalive(CANONICAL_KEEPALIVE_COMMENT)
                }
            }
        }
    }

    /// Handles one dispatched event.
    pub(crate) fn on_event(
        &mut self,
        frame: &ParsedSseFrame,
    ) -> Result<ProtocolCodecOutput, ResponseTransformError> {
        match self {
            Self::Identity => Ok(ProtocolCodecOutput::Passthrough),
            Self::ResponsesNormalize { echo_metadata } => {
                if frame
                    .event_name()
                    .and_then(|name| std::str::from_utf8(name).ok())
                    .is_some_and(crate::openai_compat::response::drop_sse_event)
                {
                    return Ok(ProtocolCodecOutput::Drop);
                }
                let (Some(metadata), SsePayload::Json(value)) =
                    (echo_metadata.as_ref(), frame.payload())
                else {
                    return Ok(ProtocolCodecOutput::Passthrough);
                };
                let mut value = value.clone();
                crate::openai_compat::response::echo_metadata_into(&mut value, metadata);
                let data = serde_json::to_vec(&value).map_err(|error| {
                    ResponseTransformError::Runtime {
                        reason: format!("failed to encode compatibility SSE event: {error}"),
                    }
                })?;
                let event = frame
                    .event_name()
                    .and_then(|name| std::str::from_utf8(name).ok())
                    .unwrap_or_default()
                    .to_owned();
                let bytes = format_sse_events(&[SseEvent {
                    event,
                    data: Bytes::from(data),
                }])?;
                Ok(ProtocolCodecOutput::Emit(bytes))
            }
            Self::ChatFromResponses {
                plan,
                translator,
                finalized,
            } => {
                if *finalized {
                    return Ok(ProtocolCodecOutput::Drop);
                }
                let event = match frame.payload() {
                    SsePayload::Done | SsePayload::Empty => return Ok(ProtocolCodecOutput::Drop),
                    SsePayload::Invalid(error) => {
                        return Err(ResponseTransformError::Runtime {
                            reason: format!("invalid Responses SSE event: {error}"),
                        });
                    }
                    SsePayload::Json(event) => event,
                };
                let chunks = translator.push(event);
                if translator.failure().is_some() {
                    *finalized = true;
                    let bytes = format_sse_events(&[failure_sse_event(event)])?;
                    return Ok(ProtocolCodecOutput::Emit(bytes));
                }

                let terminal = translator.terminal_seen();
                let stopped = translator.stopped();
                let mut output = chunks.iter().map(json_sse_event).collect::<Vec<_>>();
                if terminal || stopped {
                    output.extend(translator.finish().iter().map(json_sse_event));
                    if terminal
                        && plan.include_usage
                        && let Some(usage) = translator.usage()
                    {
                        output.push(json_sse_event(&usage_chunk(
                            translator.id(),
                            translator.created(),
                            &plan.model,
                            &usage,
                        )));
                    }
                    output.push(SseEvent {
                        event: String::new(),
                        data: Bytes::from_static(b"[DONE]"),
                    });
                    *finalized = true;
                }
                if output.is_empty() {
                    Ok(ProtocolCodecOutput::Drop)
                } else {
                    Ok(ProtocolCodecOutput::Emit(format_sse_events(&output)?))
                }
            }
        }
    }

    /// Handles upstream EOF; returns a truncation error event when no terminal event arrived.
    pub(crate) fn on_eof(&mut self) -> Option<Bytes> {
        let Self::ChatFromResponses {
            translator,
            finalized,
            ..
        } = self
        else {
            return None;
        };
        if *finalized || translator.terminal_seen() {
            return None;
        }
        *finalized = true;
        format_sse_events(&[json_sse_event(&json!({
            "error": {
                "message": "upstream response ended before a terminal event",
                "type": "server_error",
                "param": null,
                "code": "server_error"
            }
        }))])
        .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn chat_codec() -> ProtocolCodec {
        let plan = CompatResponsePlan {
            kind: CompatResponseKind::Chat {
                plan: ChatPlan {
                    n: 1,
                    stop: Vec::new(),
                    stream: true,
                    include_usage: false,
                    model: "gpt-test".to_owned(),
                },
            },
            truncation_emulate: false,
        };
        ProtocolCodec::from_compat_plan(Some(&plan))
    }

    fn responses_codec(echo_metadata: Option<Value>) -> ProtocolCodec {
        let plan = CompatResponsePlan {
            kind: CompatResponseKind::ResponsesStream { echo_metadata },
            truncation_emulate: false,
        };
        ProtocolCodec::from_compat_plan(Some(&plan))
    }

    fn frame(raw: &str) -> ParsedSseFrame {
        ParsedSseFrame::parse_raw_event(raw.as_bytes()).expect("dispatched event")
    }

    fn comment_block() -> cc_lb_upstream::NonDispatchBlock {
        let (blocks, _) = cc_lb_upstream::decode_sse_blocks(b": ping\n\n");
        blocks
            .into_iter()
            .find_map(|block| match block {
                cc_lb_upstream::SseBlock::NonDispatch(block) => Some(block),
                cc_lb_upstream::SseBlock::Event(_) => None,
            })
            .expect("comment block")
    }

    fn emitted_text(output: ProtocolCodecOutput) -> String {
        match output {
            ProtocolCodecOutput::Emit(bytes) => String::from_utf8(bytes.to_vec()).expect("utf8"),
            other => panic!("expected Emit, got {other:?}"),
        }
    }

    #[test]
    fn chat_keepalive_before_finalized_and_drop_after() {
        let mut codec = chat_codec();
        assert_eq!(
            codec.on_non_dispatch(&comment_block()),
            ProtocolCodecOutput::Keepalive(Bytes::from_static(b":\n\n"))
        );
        assert!(codec.on_eof().is_some());
        assert_eq!(
            codec.on_non_dispatch(&comment_block()),
            ProtocolCodecOutput::Drop
        );
    }

    #[test]
    fn chat_drops_empty_and_done() {
        let mut codec = chat_codec();
        assert_eq!(
            codec.on_event(&frame("data:\n\n")).expect("ok"),
            ProtocolCodecOutput::Drop
        );
        assert_eq!(
            codec.on_event(&frame("data: [DONE]\n\n")).expect("ok"),
            ProtocolCodecOutput::Drop
        );
        assert!(!codec.should_stop_upstream());
    }

    #[test]
    fn chat_invalid_json_is_runtime_error() {
        let mut codec = chat_codec();
        assert!(matches!(
            codec.on_event(&frame("data: {broken\n\n")),
            Err(ResponseTransformError::Runtime { .. })
        ));
    }

    #[test]
    fn chat_disallows_raw_fail_open() {
        assert!(!chat_codec().allows_raw_fail_open());
        assert!(ProtocolCodec::from_compat_plan(None).allows_raw_fail_open());
    }

    #[test]
    fn chat_eof_emits_truncated_error_once() {
        let mut codec = chat_codec();
        let bytes = codec.on_eof().expect("truncated error");
        let text = String::from_utf8(bytes.to_vec()).expect("utf8");
        assert!(text.contains("upstream response ended before a terminal event"));
        assert!(codec.should_stop_upstream());
        assert!(codec.on_eof().is_none());
    }

    #[test]
    fn responses_drops_metadata_event() {
        let mut codec = responses_codec(None);
        assert_eq!(
            codec
                .on_event(&frame(
                    "event: response.metadata\ndata: {\"type\":\"response.metadata\"}\n\n"
                ))
                .expect("ok"),
            ProtocolCodecOutput::Drop
        );
    }

    #[test]
    fn responses_echoes_metadata_into_json_events() {
        let mut codec = responses_codec(Some(serde_json::json!({"k": "v"})));
        let text = emitted_text(
            codec
                .on_event(&frame(
                    "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r\"}}\n\n",
                ))
                .expect("ok"),
        );
        assert!(text.starts_with("event: response.created\n"));
        assert!(text.contains("\"k\":\"v\""));
    }

    #[test]
    fn responses_passes_through_non_json_and_disallows_fail_open() {
        let mut codec = responses_codec(Some(serde_json::json!({"k": "v"})));
        assert_eq!(
            codec.on_event(&frame("data: [DONE]\n\n")).expect("ok"),
            ProtocolCodecOutput::Passthrough
        );
        assert!(!codec.allows_raw_fail_open());
        assert_eq!(
            codec.on_non_dispatch(&comment_block()),
            ProtocolCodecOutput::Keepalive(CANONICAL_KEEPALIVE_COMMENT)
        );
    }
}
