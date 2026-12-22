use axum::body::Body;
use bytes::{Bytes, BytesMut};
use http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use http::{HeaderMap, Response, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::convert::Infallible;

use crate::lifecycle::compat_request::{CompatResponseKind, CompatResponsePlan};
use crate::openai_compat;
use crate::openai_compat::chat::buffered_sse_frames;
use crate::sse_frame::{ParsedSseFrame, SsePayload};
use cc_lb_upstream::{SseBlock, SseDecoder};

pub(crate) const CHAT_STREAM_PREFIX_CAP_BYTES: usize = 1024 * 1024;

/// Maximum number of bytes retained while collecting a response for a
/// compatibility conversion. The caller supplies the configured request cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CollectError {
    BodyTooLarge,
    BodyRead,
    IncompleteStream,
}

impl CollectError {
    /// Public error message for a failed compatibility conversion.
    pub(crate) fn public_message(&self) -> &'static str {
        match self {
            Self::BodyTooLarge => "upstream response exceeded the compatibility buffer",
            Self::BodyRead => "upstream response body could not be read",
            Self::IncompleteStream => "upstream response ended before a terminal event",
        }
    }
}

/// Collect an upstream body without allowing an unbounded compatibility buffer.
pub(crate) async fn collect_body(mut body: Body, cap: usize) -> Result<Bytes, CollectError> {
    let mut bytes = BytesMut::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| CollectError::BodyRead)?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        if data.len() > cap.saturating_sub(bytes.len()) {
            return Err(CollectError::BodyTooLarge);
        }
        bytes.extend_from_slice(&data);
    }
    Ok(bytes.freeze())
}

pub(crate) struct AggregatedResponse {
    pub(crate) response: Response<Body>,
    pub(crate) observed_usage: Option<crate::usage_parser::UsageCounts>,
}

/// Aggregate a Responses SSE body into one public Response JSON body.
///
/// The upstream status is retained for non-SSE error bodies; an SSE terminal
/// failure supplies its own public status and envelope. A missing terminal is
/// deliberately surfaced as a gateway error rather than a partial 200.
pub(crate) async fn aggregate_response(
    response: Response<Body>,
    echo_metadata: Option<Value>,
    cap: usize,
    tier_policy: crate::usage_parser::ServiceTierMergePolicy,
) -> Result<AggregatedResponse, CollectError> {
    let (parts, body) = response.into_parts();
    let status = parts.status;
    let headers = parts.headers;
    let body = collect_body(body, cap).await?;
    finish_aggregate_response(status, &headers, &body, echo_metadata, tier_policy)
}

fn finish_aggregate_response(
    status: StatusCode,
    headers: &HeaderMap,
    body: &Bytes,
    echo_metadata: Option<Value>,
    tier_policy: crate::usage_parser::ServiceTierMergePolicy,
) -> Result<AggregatedResponse, CollectError> {
    if !is_sse_content_type(headers) {
        if !status.is_success()
            && let Some(public) =
                openai_compat::response::public_error_from_detail(status.as_u16(), body)
        {
            return Ok(AggregatedResponse {
                response: json_response(status, public),
                observed_usage: None,
            });
        }
        return Ok(AggregatedResponse {
            response: json_response(status, body.to_vec()),
            observed_usage: None,
        });
    }

    let mut aggregator = openai_compat::response::SseAggregator::new(echo_metadata);
    let mut pre_terminal_tier = crate::usage_parser::UsageCounts::default();
    for frame in buffered_sse_frames(body) {
        let SsePayload::Json(event) = frame.payload() else {
            continue;
        };
        if event
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|event_type| !openai_compat::response::drop_sse_event(event_type))
        {
            crate::usage_parser::accumulate_sse_usage_value_for_shape_with_policy(
                event,
                None,
                &mut pre_terminal_tier,
                crate::provider_capability::UsageShape::OpenaiResponses,
                tier_policy,
            );
        }
        aggregator.push(event);
        if aggregator.has_terminal() {
            break;
        }
    }
    match aggregator.finish() {
        openai_compat::response::AggregateOutcome::Response(value) => {
            let body = serde_json::to_vec(&value).map_err(|_| CollectError::BodyRead)?;
            let mut observed =
                crate::usage_parser::observe_non_stream_json_value_for_shape_with_policy(
                    &value,
                    crate::provider_capability::UsageShape::OpenaiResponses,
                    tier_policy,
                )
                .usage;
            if observed.present {
                if tier_policy == crate::usage_parser::ServiceTierMergePolicy::OpenaiOauth {
                    crate::usage_parser::preserve_prior_openai_oauth_service_tier(
                        Some(&pre_terminal_tier),
                        &mut observed,
                    );
                } else if observed.service_tier.is_none() {
                    observed.service_tier = pre_terminal_tier.service_tier;
                    observed.service_tier_source = pre_terminal_tier.service_tier_source;
                }
            }
            Ok(AggregatedResponse {
                response: json_response(StatusCode::OK, body),
                observed_usage: observed.present.then_some(observed),
            })
        }
        openai_compat::response::AggregateOutcome::Error {
            status,
            body,
            retry_after,
        } => Ok(AggregatedResponse {
            response: json_response_with_retry_after(
                StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
                body,
                retry_after,
            ),
            observed_usage: None,
        }),
        openai_compat::response::AggregateOutcome::Truncated => Err(CollectError::IncompleteStream),
    }
}
/// Result of scanning an SSE compatibility prefix before committing to a downstream client.
pub(crate) enum PreOutputInspection {
    /// No pre-output overload occurred; pass the reconstructed response downstream.
    Ready(Response<Body>),
    /// Upstream reported overload (`server_is_overloaded` / `service_unavailable_error` /
    /// `overloaded_error`) before emitting any output-bearing event.
    Overloaded {
        response: Response<Body>,
        retry_after: Option<std::time::Duration>,
    },
}

fn reattach_prefix_body(
    parts: http::response::Parts,
    prefix: Vec<u8>,
    mut remaining: Body,
) -> Response<Body> {
    let stream = async_stream::stream! {
        if !prefix.is_empty() {
            yield Ok::<Bytes, Infallible>(Bytes::from(prefix));
        }
        while let Some(frame) = remaining.frame().await {
            let Ok(frame) = frame else { break };
            let Ok(data) = frame.into_data() else { continue };
            if !data.is_empty() {
                yield Ok::<Bytes, Infallible>(data);
            }
        }
    };
    Response::from_parts(parts, Body::from_stream(stream))
}

/// Inspect pre-output SSE events for overload errors on buffered or prefix-held compatibility
/// paths without introducing buffering delay once output starts.
pub(crate) async fn inspect_pre_output_overload(
    response: Response<Body>,
    cap: usize,
) -> Result<PreOutputInspection, CollectError> {
    if !is_sse_content_type(response.headers()) {
        return Ok(PreOutputInspection::Ready(response));
    }
    let (parts, mut body) = response.into_parts();
    let mut held = Vec::new();
    let mut decoder = SseDecoder::new(usize::MAX);
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| CollectError::BodyRead)?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        let remaining_cap = cap.saturating_sub(held.len());
        let inspect_len = data.len().min(remaining_cap);
        held.extend_from_slice(&data);
        decoder.push(&data[..inspect_len]);
        while let Ok(Some(block)) = decoder.next_block() {
            let SseBlock::Event(frame) = block else {
                continue;
            };
            let parsed = ParsedSseFrame::parse(frame);
            if parsed.is_done() {
                return Ok(PreOutputInspection::Ready(reattach_prefix_body(
                    parts, held, body,
                )));
            }
            let SsePayload::Json(event) = parsed.payload() else {
                continue;
            };
            match openai_compat::response::classify_early_event(event) {
                openai_compat::response::EarlyEvent::Overloaded { retry_after } => {
                    let (status, err_body, parsed_retry_after) = chat_failure(event).unwrap_or((
                        StatusCode::SERVICE_UNAVAILABLE,
                        serde_json::to_vec(&json!({
                            "error": {
                                "message": "Service temporarily overloaded.",
                                "type": "service_unavailable_error",
                                "param": null,
                                "code": "server_is_overloaded"
                            }
                        }))
                        .unwrap_or_default(),
                        retry_after,
                    ));
                    let retry_after = parsed_retry_after.or(retry_after);
                    return Ok(PreOutputInspection::Overloaded {
                        response: json_response_with_retry_after(status, err_body, retry_after),
                        retry_after,
                    });
                }
                openai_compat::response::EarlyEvent::Output
                | openai_compat::response::EarlyEvent::ContextOverflow
                | openai_compat::response::EarlyEvent::OtherTerminal => {
                    return Ok(PreOutputInspection::Ready(reattach_prefix_body(
                        parts, held, body,
                    )));
                }
                openai_compat::response::EarlyEvent::Pending => {}
            }
        }
        if held.len() > cap {
            return Err(CollectError::BodyTooLarge);
        }
    }
    Ok(PreOutputInspection::Ready(Response::from_parts(
        parts,
        Body::from(held),
    )))
}

/// Returns `true` if a buffered SSE or JSON body already emitted an output-bearing event.
pub(crate) fn buffered_body_has_output(headers: &HeaderMap, body: &[u8]) -> bool {
    if is_sse_content_type(headers) {
        for frame in buffered_sse_frames(body) {
            if frame.is_done() {
                return true;
            }
            if let SsePayload::Json(event) = frame.payload()
                && matches!(
                    openai_compat::response::classify_early_event(event),
                    openai_compat::response::EarlyEvent::Output
                )
            {
                return true;
            }
        }
        false
    } else if let Ok(value) = sonic_rs::from_slice::<Value>(body) {
        !matches!(
            openai_compat::response::classify_early_event(&value),
            openai_compat::response::EarlyEvent::Overloaded { .. }
                | openai_compat::response::EarlyEvent::ContextOverflow
                | openai_compat::response::EarlyEvent::OtherTerminal
        )
    } else {
        false
    }
}

/// Inspect only the prefix before the first output event. Once output starts,
/// the held prefix and all remaining upstream frames are relayed incrementally.
pub(crate) async fn inspect_truncation_response(
    response: Response<Body>,
    cap: usize,
) -> Result<(Response<Body>, bool), CollectError> {
    if !is_sse_content_type(response.headers()) {
        return Ok((response, false));
    }
    let (parts, body) = response.into_parts();
    let mut body = body;
    let mut held = Vec::new();
    let mut decoder = SseDecoder::new(usize::MAX);
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| CollectError::BodyRead)?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        let remaining_cap = cap.saturating_sub(held.len());
        let inspect_len = data.len().min(remaining_cap);
        let inspect_slice = &data[..inspect_len];
        held.extend_from_slice(&data);
        decoder.push(inspect_slice);
        let mut output_started = false;
        while let Ok(Some(block)) = decoder.next_block() {
            let SseBlock::Event(frame) = block else {
                continue;
            };
            let parsed = ParsedSseFrame::parse(frame);
            if parsed.is_done() {
                continue;
            }
            let SsePayload::Json(event) = parsed.payload() else {
                continue;
            };
            match openai_compat::response::classify_early_event(event) {
                openai_compat::response::EarlyEvent::Output => {
                    output_started = true;
                    break;
                }
                openai_compat::response::EarlyEvent::ContextOverflow => {
                    return Ok((Response::from_parts(parts, Body::from(held)), true));
                }
                openai_compat::response::EarlyEvent::Overloaded { .. }
                | openai_compat::response::EarlyEvent::OtherTerminal
                | openai_compat::response::EarlyEvent::Pending => {}
            }
        }
        if output_started {
            let prefix = std::mem::take(&mut held);
            let stream = async_stream::stream! {
                if !prefix.is_empty() {
                    yield Ok::<Bytes, Infallible>(Bytes::from(prefix));
                }
                while let Some(frame) = body.frame().await {
                    let Ok(frame) = frame else { break };
                    let Ok(data) = frame.into_data() else { continue };
                    if !data.is_empty() {
                        yield Ok::<Bytes, Infallible>(data);
                    }
                }
            };
            return Ok((
                Response::from_parts(parts, Body::from_stream(stream)),
                false,
            ));
        }
        if held.len() > cap {
            return Err(CollectError::BodyTooLarge);
        }
    }
    Ok((Response::from_parts(parts, Body::from(held)), false))
}
/// Result of preflighting a translated Chat Completions stream.
pub(crate) enum ChatStreamInspection {
    /// The stream produced output (or a terminal success event); relay it
    /// incrementally after the held prefix.
    Ready(Response<Body>),
    /// The stream failed before producing any output; return this public error
    /// response instead of committing the translated HTTP 200 headers.
    Failed(Response<Body>),
}

/// Hold a translated Chat stream until its first output-bearing event or a
/// terminal event. This is the only point where a provider failure can still
/// become an HTTP error: once the response headers are sent, later SSE errors
/// must remain in-band.
pub(crate) async fn inspect_chat_stream_response(
    response: Response<Body>,
    cap: usize,
) -> Result<ChatStreamInspection, CollectError> {
    let (parts, body) = response.into_parts();
    let mut body = body;
    // Held frames keep their original `Bytes` (no copy). Only the unparsed
    // tail is copied into the decoder, and the budget is checked before a frame is
    // retained, so the prefix never holds more than `cap` bytes plus one frame.
    let mut held: Vec<Bytes> = Vec::new();
    let mut held_len = 0usize;
    let mut decoder = SseDecoder::new(usize::MAX);
    let mut decided = false;
    while !decided {
        let Some(frame) = body.frame().await else {
            break;
        };
        let frame = frame.map_err(|_| CollectError::BodyRead)?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        held_len += data.len();
        if held_len > cap {
            // Over budget: relay this frame unscanned and stop holding.
            held.push(data);
            break;
        }
        decoder.push(&data);
        held.push(data);
        while let Ok(Some(block)) = decoder.next_block() {
            let SseBlock::Event(frame) = block else {
                continue;
            };
            let parsed = ParsedSseFrame::parse(frame);
            if parsed.is_done() {
                decided = true;
                break;
            }
            let SsePayload::Json(event) = parsed.payload() else {
                continue;
            };
            let kind = event
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if matches!(kind, "response.failed" | "error") {
                let (status, body, retry_after) = chat_failure(event).unwrap_or((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    serde_json::to_vec(&json!({
                        "error": {
                            "message": "The upstream request failed.",
                            "type": "server_error",
                            "param": null,
                            "code": "server_error"
                        }
                    }))
                    .unwrap_or_default(),
                    None,
                ));
                return Ok(ChatStreamInspection::Failed(
                    json_response_with_retry_after(status, body, retry_after),
                ));
            }
            if matches!(
                kind,
                "response.output_text.delta"
                    | "response.refusal.delta"
                    | "response.function_call_arguments.delta"
            ) || (kind == "response.output_item.added"
                && event
                    .get("item")
                    .and_then(|item| item.get("type"))
                    .and_then(Value::as_str)
                    == Some("function_call"))
            {
                decided = true;
                break;
            }
            if matches!(kind, "response.completed" | "response.incomplete") {
                decided = true;
                break;
            }
        }
    }
    let stream = async_stream::stream! {
        for data in held {
            if !data.is_empty() {
                yield Ok::<Bytes, Infallible>(data);
            }
        }
        while let Some(frame) = body.frame().await {
            let Ok(frame) = frame else { break };
            let Ok(data) = frame.into_data() else { continue };
            if !data.is_empty() {
                yield Ok::<Bytes, Infallible>(data);
            }
        }
    };
    Ok(ChatStreamInspection::Ready(Response::from_parts(
        parts,
        Body::from_stream(stream),
    )))
}

#[derive(Debug)]
enum ChatConversionError {
    Collect(CollectError),
    Public {
        status: StatusCode,
        body: Vec<u8>,
        retry_after: Option<std::time::Duration>,
    },
}

fn chat_failure(error_event: &Value) -> Option<(StatusCode, Vec<u8>, Option<std::time::Duration>)> {
    let mut aggregator = openai_compat::response::SseAggregator::new(None);
    aggregator.push(error_event);
    match aggregator.finish() {
        openai_compat::response::AggregateOutcome::Error {
            status,
            body,
            retry_after,
        } => Some((
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            body,
            retry_after,
        )),
        _ => None,
    }
}

fn chat_from_sse(
    plan: &crate::openai_compat::chat::ChatPlan,
    body: &[u8],
) -> Result<Vec<u8>, ChatConversionError> {
    let (id, created) = crate::openai_compat::chat::new_identity();
    let mut translator =
        crate::openai_compat::chat::ChatStreamTranslator::new(plan, id.clone(), created, 0);
    let mut stream_chunks = Vec::new();
    for frame in buffered_sse_frames(body) {
        let SsePayload::Json(event) = frame.payload() else {
            continue;
        };
        stream_chunks.extend(translator.push(event));
        if translator.failure().is_some() {
            let (status, body, retry_after) = chat_failure(event).unwrap_or((
                StatusCode::INTERNAL_SERVER_ERROR,
                serde_json::to_vec(&json!({
                    "error": {
                        "message": "The upstream request failed.",
                        "type": "server_error",
                        "param": null,
                        "code": "server_error"
                    }
                }))
                .unwrap_or_default(),
                None,
            ));
            return Err(ChatConversionError::Public {
                status,
                body,
                retry_after,
            });
        }
    }
    if !translator.terminal_seen() && !translator.stopped() {
        return Err(ChatConversionError::Collect(CollectError::IncompleteStream));
    }
    if !plan.stream {
        translator.finish();
        let output = crate::openai_compat::chat::chat_completion_from_streams(
            plan,
            id,
            created,
            vec![translator],
        );
        return serde_json::to_vec(&output)
            .map_err(|_| ChatConversionError::Collect(CollectError::BodyRead));
    }
    let usage = translator.usage();
    stream_chunks.extend(translator.finish());
    if plan.include_usage
        && !translator.stopped()
        && let Some(usage) = usage
    {
        stream_chunks.push(crate::openai_compat::chat::usage_chunk(
            &id,
            created,
            &plan.model,
            &usage,
        ));
    }
    let mut output = Vec::new();
    for chunk in stream_chunks {
        let data = serde_json::to_vec(&chunk)
            .map_err(|_| ChatConversionError::Collect(CollectError::BodyRead))?;
        output.extend_from_slice(b"data: ");
        output.extend_from_slice(&data);
        output.extend_from_slice(b"\n\n");
    }
    output.extend_from_slice(b"data: [DONE]\n\n");
    Ok(output)
}

/// Convert a translated Responses SSE stream to the public Chat Completions
/// shape. The response is buffered so translator state (stop sequences,
/// tool-call fragments, and usage) is request-scoped and deterministic.
pub(crate) fn convert_buffered_plan(
    plan: &CompatResponsePlan,
    status: StatusCode,
    mut headers: HeaderMap,
    body: Bytes,
    is_model_allowed: &dyn Fn(&str) -> bool,
) -> Result<Response<Body>, CollectError> {
    let (status, body, content_type) = match &plan.kind {
        CompatResponseKind::ModelsList => {
            if !status.is_success() {
                let converted =
                    openai_compat::response::public_error_from_detail(status.as_u16(), &body)
                        .unwrap_or_else(|| body.to_vec());
                return Ok(response_with_headers(status, headers, converted, None));
            }
            let value = sonic_rs::from_slice::<Value>(&body).map_err(|_| CollectError::BodyRead)?;
            let Some(public) = openai_compat::models::public_model_list(&value, is_model_allowed)
            else {
                return Err(CollectError::BodyRead);
            };
            (
                status,
                serde_json::to_vec(&public).map_err(|_| CollectError::BodyRead)?,
                "application/json",
            )
        }
        CompatResponseKind::ModelsGet { id } => {
            if !status.is_success() {
                let converted =
                    openai_compat::response::public_error_from_detail(status.as_u16(), &body)
                        .unwrap_or_else(|| body.to_vec());
                return Ok(response_with_headers(status, headers, converted, None));
            }
            if !is_model_allowed(id) {
                let body = openai_compat::models::model_not_found_body(id);
                return Ok(response_with_headers(
                    StatusCode::NOT_FOUND,
                    headers,
                    body,
                    None,
                ));
            }
            let value = sonic_rs::from_slice::<Value>(&body).map_err(|_| CollectError::BodyRead)?;
            let Some(public) = openai_compat::models::public_model(&value, id, is_model_allowed)
            else {
                let body = openai_compat::models::model_not_found_body(id);
                return Ok(response_with_headers(
                    StatusCode::NOT_FOUND,
                    headers,
                    body,
                    None,
                ));
            };
            (
                status,
                serde_json::to_vec(&public).map_err(|_| CollectError::BodyRead)?,
                "application/json",
            )
        }
        CompatResponseKind::Chat { plan } => {
            if !status.is_success() {
                let body =
                    openai_compat::response::public_error_from_detail(status.as_u16(), &body)
                        .unwrap_or_else(|| body.to_vec());
                return Ok(response_with_headers(status, headers, body, None));
            }
            let body = match chat_from_sse(plan, &body) {
                Ok(body) => body,
                Err(ChatConversionError::Public {
                    status,
                    body,
                    retry_after,
                }) => {
                    insert_retry_after_header(&mut headers, retry_after);
                    return Ok(response_with_headers(status, headers, body, None));
                }
                Err(ChatConversionError::Collect(error)) => return Err(error),
            };
            let content_type = if plan.stream {
                "text/event-stream"
            } else {
                "application/json"
            };
            (StatusCode::OK, body, content_type)
        }
        CompatResponseKind::ImagesStream { kind } => {
            if !status.is_success() {
                let body =
                    openai_compat::response::public_error_from_detail(status.as_u16(), &body)
                        .unwrap_or_else(|| body.to_vec());
                return Ok(response_with_headers(status, headers, body, None));
            }
            let value = sonic_rs::from_slice::<Value>(&body).map_err(|_| CollectError::BodyRead)?;
            (
                status,
                openai_compat::images::image_json_to_sse(*kind, &value),
                "text/event-stream",
            )
        }
        CompatResponseKind::Transcription { format } => {
            if !status.is_success() {
                let body =
                    openai_compat::response::public_error_from_detail(status.as_u16(), &body)
                        .unwrap_or_else(|| body.to_vec());
                return Ok(response_with_headers(status, headers, body, None));
            }
            let Some((content_type, body)) =
                openai_compat::transcription::transcription_response(*format, &body)
            else {
                return Err(CollectError::BodyRead);
            };
            (status, body, content_type)
        }
        _ => {
            if !status.is_success() {
                let body =
                    openai_compat::response::public_error_from_detail(status.as_u16(), &body)
                        .unwrap_or_else(|| body.to_vec());
                return Ok(response_with_headers(status, headers, body, None));
            }
            return Ok(response_with_headers(status, headers, body.to_vec(), None));
        }
    };
    Ok(response_with_headers(
        status,
        headers,
        body,
        Some(content_type),
    ))
}

pub(crate) fn insert_retry_after_header(
    headers: &mut HeaderMap,
    retry_after: Option<std::time::Duration>,
) {
    let Some(delay) = retry_after else {
        return;
    };
    let secs = if delay.is_zero() {
        0
    } else {
        delay
            .as_secs()
            .saturating_add(u64::from(delay.subsec_nanos() > 0))
            .max(1)
    };
    if let Ok(value) = http::HeaderValue::from_str(&secs.to_string()) {
        headers.insert(http::header::RETRY_AFTER, value);
    }
}

fn json_response(status: StatusCode, body: Vec<u8>) -> Response<Body> {
    response_with_headers(status, HeaderMap::new(), body, Some("application/json"))
}

fn json_response_with_retry_after(
    status: StatusCode,
    body: Vec<u8>,
    retry_after: Option<std::time::Duration>,
) -> Response<Body> {
    let mut headers = HeaderMap::new();
    insert_retry_after_header(&mut headers, retry_after);
    response_with_headers(status, headers, body, Some("application/json"))
}

fn response_with_headers(
    status: StatusCode,
    mut headers: HeaderMap,
    body: Vec<u8>,
    content_type: Option<&'static str>,
) -> Response<Body> {
    headers.remove(CONTENT_LENGTH);
    headers.remove(http::header::CONTENT_ENCODING);
    if let Some(content_type) = content_type {
        headers.insert(CONTENT_TYPE, http::HeaderValue::from_static(content_type));
    }
    headers.insert(
        CONTENT_LENGTH,
        http::HeaderValue::from_str(&body.len().to_string())
            .expect("body length is a valid header value"),
    );
    let mut builder = Response::builder().status(status);
    *builder.headers_mut().expect("response builder headers") = headers;
    builder
        .body(Body::from(body))
        .expect("response body construction")
}
pub(crate) fn compact_response_body(aggregated: &[u8]) -> Result<Vec<u8>, CollectError> {
    let aggregated =
        sonic_rs::from_slice::<Value>(aggregated).map_err(|_| CollectError::BodyRead)?;
    let compact = openai_compat::compact::compaction_resource(&aggregated);
    serde_json::to_vec(&compact).map_err(|_| CollectError::BodyRead)
}

pub(crate) fn requires_buffered_response(plan: &CompatResponsePlan) -> bool {
    match &plan.kind {
        CompatResponseKind::ResponsesAggregate { .. }
        | CompatResponseKind::Compact
        | CompatResponseKind::ModelsList
        | CompatResponseKind::ModelsGet { .. }
        | CompatResponseKind::ImagesStream { .. }
        | CompatResponseKind::Transcription { .. } => true,
        CompatResponseKind::Chat { plan } => !plan.stream || plan.n > 1,
        CompatResponseKind::ResponsesStream { .. } => false,
    }
}

pub(crate) fn normalize_stream_events(plan: &CompatResponsePlan) -> bool {
    matches!(&plan.kind, CompatResponseKind::ResponsesStream { .. })
}

fn is_sse_content_type(headers: &HeaderMap) -> bool {
    headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("text/event-stream"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat_plan(stream: bool) -> crate::openai_compat::chat::ChatPlan {
        crate::openai_compat::chat::ChatPlan {
            n: 1,
            stop: Vec::new(),
            stream,
            include_usage: false,
            model: "m".to_owned(),
        }
    }

    #[test]
    fn buffered_sse_frames_accept_lf_crlf_and_cr_delimiters() {
        for body in [
            &b"data: {\"type\":\"response.completed\"}\n\ndata: [DONE]\n\n"[..],
            &b"data: {\"type\":\"response.completed\"}\r\n\r\ndata: [DONE]\r\n\r\n"[..],
            &b"data: {\"type\":\"response.completed\"}\r\rdata: [DONE]\r\r"[..],
            &b"data: {\"type\":\"response.completed\"}\n\ndata: [DONE]"[..],
        ] {
            let frames = buffered_sse_frames(body);
            assert_eq!(frames.len(), 2, "{body:?}");
            assert_eq!(
                frames[0].payload(),
                &SsePayload::Json(json!({"type": "response.completed"}))
            );
            assert!(frames[1].is_done(), "{body:?}");
        }
    }

    #[test]
    fn buffered_chat_failure_maps_context_overflow_to_400() {
        let body = br#"data: {"type":"response.failed","response":{"error":{"code":"context_length_exceeded","message":"too long"}}}

"#;
        let error = chat_from_sse(&chat_plan(false), body).expect_err("failure");
        let ChatConversionError::Public { status, body, .. } = error else {
            panic!("expected public error");
        };
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let value: Value = sonic_rs::from_slice(&body).expect("error JSON");
        assert_eq!(value["error"]["code"], "context_length_exceeded");
    }

    #[test]
    fn buffered_chat_truncation_is_not_a_partial_success() {
        let body = br#"data: {"type":"response.output_text.delta","delta":"partial"}

"#;
        let error = chat_from_sse(&chat_plan(false), body).expect_err("truncated");
        assert!(matches!(
            error,
            ChatConversionError::Collect(CollectError::IncompleteStream)
        ));
    }

    #[tokio::test]
    async fn chat_stream_prefix_failure_becomes_public_http_error() {
        let response = Response::builder()
            .body(Body::from(
                "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"too long\"}}}\n\n",
            ))
            .expect("response");
        let result = inspect_chat_stream_response(response, 4096)
            .await
            .expect("inspection");
        let ChatStreamInspection::Failed(response) = result else {
            panic!("expected public failure response");
        };
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let value: Value = sonic_rs::from_slice(&body).expect("JSON error");
        assert_eq!(value["error"]["code"], "context_length_exceeded");
    }
    #[tokio::test]
    async fn chat_stream_prefix_over_cap_commits_headers_and_relay() {
        let response = Response::builder()
            .body(Body::from(format!(
                "data: {{\"type\":\"response.created\",\"padding\":\"{}\"}}\n\n",
                "x".repeat(32)
            )))
            .expect("response");
        let result = inspect_chat_stream_response(response, 8)
            .await
            .expect("inspection");
        let ChatStreamInspection::Ready(response) = result else {
            panic!("expected committed stream");
        };
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn chat_stream_prefix_oversized_frame_is_relayed_without_buffering() {
        let frame = format!(
            "data: {{\"type\":\"error\",\"padding\":\"{}\"}}\n\n",
            "x".repeat(64)
        );
        let response = Response::builder()
            .body(Body::from(frame.clone()))
            .expect("response");
        let result = inspect_chat_stream_response(response, 16)
            .await
            .expect("inspection");
        // A frame past the hold budget is committed and relayed intact, not
        // copied in for scanning first.
        let ChatStreamInspection::Ready(response) = result else {
            panic!("expected committed stream");
        };
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(body, Bytes::from(frame));
    }

    #[tokio::test]
    async fn chat_stream_prefix_output_remains_incremental() {
        let response = Response::builder()
            .body(Body::from_stream(async_stream::stream! {
                yield Ok::<Bytes, Infallible>(Bytes::from_static(
                    b"data: {\"type\":\"response.created\",\"response\":{}}\n\n",
                ));
                yield Ok::<Bytes, Infallible>(Bytes::from_static(
                    b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hello\"}\n\n\
                       data: {\"type\":\"response.completed\",\"response\":{}}\n\n",
                ));
            }))
            .expect("response");
        let result = inspect_chat_stream_response(response, 4096)
            .await
            .expect("inspection");
        let ChatStreamInspection::Ready(response) = result else {
            panic!("expected ready stream");
        };
        assert_eq!(response.status(), StatusCode::OK);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        assert!(
            body.windows(b"response.output_text.delta".len())
                .any(|window| window == b"response.output_text.delta")
        );
    }

    #[tokio::test]
    async fn truncation_prefix_over_cap_is_body_error_not_retryable_overflow() {
        let response = Response::builder()
            .header(CONTENT_TYPE, "text/event-stream")
            .body(Body::from(
                "data: {\"type\":\"response.created\",\"response\":{}}\n\n",
            ))
            .expect("response");
        let error = inspect_truncation_response(response, 8)
            .await
            .expect_err("cap");
        assert_eq!(error, CollectError::BodyTooLarge);
    }

    #[tokio::test]
    async fn truncation_prefix_allows_coalesced_chunk_when_first_output_fits_cap() {
        let first_output = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n";
        let trailing = format!(
            "data: {{\"type\":\"response.output_text.delta\",\"delta\":\"{}\"}}\n\ndata: {{\"type\":\"response.completed\",\"response\":{{}}}}\n\n",
            "x".repeat(256)
        );
        let full_chunk = format!("{first_output}{trailing}");
        let cap = first_output.len() + 16;
        assert!(full_chunk.len() > cap);
        let response = Response::builder()
            .header(CONTENT_TYPE, "text/event-stream")
            .body(Body::from(full_chunk.clone()))
            .expect("response");
        let (relayed, overflow) = inspect_truncation_response(response, cap)
            .await
            .expect("first output within prefix cap should relay full chunk");
        assert!(!overflow);
        let collected = relayed
            .into_body()
            .collect()
            .await
            .expect("body collects")
            .to_bytes();
        assert_eq!(collected, Bytes::from(full_chunk));
    }

    #[tokio::test]
    async fn disallowed_model_get_returns_model_not_found() {
        let plan = CompatResponsePlan {
            kind: CompatResponseKind::ModelsGet { id: "gpt-x".into() },
            truncation_emulate: false,
        };
        let response = convert_buffered_plan(
            &plan,
            StatusCode::OK,
            HeaderMap::new(),
            Bytes::from_static(br#"{"models":[{"slug":"gpt-x"}]}"#),
            &|_| false,
        )
        .expect("model response");
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let value: Value = sonic_rs::from_slice(&body).expect("error JSON");
        assert_eq!(value["error"]["code"], "model_not_found");
    }

    #[tokio::test]
    async fn aggregate_response_preserves_earlier_oauth_priority_when_terminal_event_is_default_without_mutating_body()
     {
        use crate::usage_parser::ServiceTierMergePolicy;

        let sse = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_agg_prio\",\"object\":\"response\",\"status\":\"in_progress\",\"service_tier\":\"auto\"}}\n\n",
            "data: {\"type\":\"response.in_progress\",\"response\":{\"id\":\"resp_agg_prio\",\"object\":\"response\",\"status\":\"in_progress\",\"service_tier\":\"priority\",\"usage\":{\"input_tokens\":10,\"output_tokens\":2}}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_agg_prio\",\"object\":\"response\",\"status\":\"completed\",\"service_tier\":\"default\",\"usage\":{\"input_tokens\":10,\"output_tokens\":8,\"total_tokens\":18}}}\n\n",
        );
        let response = Response::builder()
            .header(CONTENT_TYPE, "text/event-stream")
            .body(Body::from(sse))
            .expect("response");
        let AggregatedResponse {
            response: aggregated,
            observed_usage,
        } = aggregate_response(response, None, 65_536, ServiceTierMergePolicy::OpenaiOauth)
            .await
            .expect("aggregates");
        let usage = observed_usage.expect("observed usage");
        assert_eq!(usage.service_tier.as_deref(), Some("priority"));
        assert_eq!(usage.input_tokens, 10);
        assert_eq!(usage.output_tokens, 8);

        let body = aggregated
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let client_json: Value = sonic_rs::from_slice(&body).expect("client JSON");
        assert_eq!(
            client_json["service_tier"].as_str(),
            Some("default"),
            "client-visible aggregated response body must remain untouched"
        );
    }

    #[tokio::test]
    async fn aggregate_response_stops_accounting_at_first_terminal_frame_matching_client_body() {
        use crate::usage_parser::ServiceTierMergePolicy;

        let sse = concat!(
            "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_two_terminals\",\"object\":\"response\",\"status\":\"in_progress\",\"service_tier\":\"priority\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_two_terminals\",\"object\":\"response\",\"status\":\"completed\",\"service_tier\":\"default\",\"usage\":{\"input_tokens\":10,\"output_tokens\":8,\"total_tokens\":18}}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_two_terminals\",\"object\":\"response\",\"status\":\"completed\",\"service_tier\":\"flex\",\"usage\":{\"input_tokens\":10,\"output_tokens\":30,\"total_tokens\":40}}}\n\n",
        );
        let response = Response::builder()
            .header(CONTENT_TYPE, "text/event-stream")
            .body(Body::from(sse))
            .expect("response");
        let AggregatedResponse {
            response: aggregated,
            observed_usage,
        } = aggregate_response(response, None, 65_536, ServiceTierMergePolicy::OpenaiOauth)
            .await
            .expect("aggregates");
        let usage = observed_usage.expect("observed usage");
        assert_eq!(usage.input_tokens, 10);
        assert_eq!(usage.output_tokens, 8);
        assert_eq!(usage.service_tier.as_deref(), Some("priority"));

        let body = aggregated
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        let client_json: Value = sonic_rs::from_slice(&body).expect("client JSON");
        assert_eq!(client_json["usage"]["output_tokens"].as_u64(), Some(8));
    }

    #[tokio::test]
    async fn aggregate_response_preserves_unknown_usage_when_terminal_usage_is_malformed() {
        use crate::usage_parser::ServiceTierMergePolicy;

        let sse = concat!(
            "data: {\"type\":\"response.in_progress\",\"response\":{\"id\":\"resp_bad_usage\",\"object\":\"response\",\"status\":\"in_progress\",\"service_tier\":\"priority\"}}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_bad_usage\",\"object\":\"response\",\"status\":\"completed\",\"service_tier\":\"default\",\"usage\":\"unavailable\"}}\n\n",
        );
        let response = Response::builder()
            .header(CONTENT_TYPE, "text/event-stream")
            .body(Body::from(sse))
            .expect("response");
        let AggregatedResponse { observed_usage, .. } =
            aggregate_response(response, None, 65_536, ServiceTierMergePolicy::OpenaiOauth)
                .await
                .expect("aggregates");
        assert!(
            observed_usage.is_none(),
            "malformed scalar usage in terminal response must remain unbillable/unknown"
        );
    }
}
