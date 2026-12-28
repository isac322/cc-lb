use crate::common;

use std::io::Write as _;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use cc_lb_engine::{Body, DispatchError, LifecycleConfig, UpstreamDispatch};
use cc_lb_upstream::SignedRequest;
use http::header::{ACCEPT_ENCODING, CONNECTION, CONTENT_ENCODING, CONTENT_TYPE};
use http::{HeaderMap, HeaderValue, Response, StatusCode};
use http_body_util::BodyExt as _;

use common::{
    DispatchMode, MockDispatch, TestAuthn, TestLifecycleBus, TestState, collect_body,
    lifecycle_with, lifecycle_with_parts, messages_request,
};

#[tokio::test]
async fn protocol_response_headers_pass_through_unchanged() {
    let state = TestState::default();
    let headers = protocol_headers();
    let lifecycle = lifecycle_with(
        TestAuthn::new(state.clone()),
        MockDispatch {
            state,
            mode: DispatchMode::HeadersOk(headers.clone()),
        },
    );

    let request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","messages":[]}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle
        .handle(request, &auth)
        .await
        .expect("lifecycle handles request");
    let (status, actual, _body) = collect_body(response).await;

    assert_eq!(status, StatusCode::OK);
    let mut preserved = 0;
    for (name, expected) in &headers {
        let actual = actual.get(name).and_then(|value| value.to_str().ok());
        assert_eq!(actual, expected.to_str().ok(), "header {name} changed");
        preserved += 1;
    }
    println!("protocol_headers_preserved={preserved}");
}

#[tokio::test]
async fn upstream_error_response_passes_through_without_body_rewrite() {
    let state = TestState::default();
    let body = gzipped_anthropic_error_body();
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert("request-id", HeaderValue::from_static("req_error"));
    headers.insert(CONNECTION, HeaderValue::from_static("x-hop"));
    headers.insert("x-hop", HeaderValue::from_static("strip-me"));
    let lifecycle = lifecycle_with(
        TestAuthn::new(state.clone()),
        MockDispatch {
            state,
            mode: DispatchMode::Raw {
                status: StatusCode::BAD_REQUEST,
                headers,
                body: body.clone(),
            },
        },
    );

    let request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","messages":[]}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle
        .handle(request, &auth)
        .await
        .expect("lifecycle handles request");
    let (status, actual, actual_body) = collect_body(response).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(actual_body, body);
    assert_eq!(
        actual
            .get(CONTENT_ENCODING)
            .and_then(|value| value.to_str().ok()),
        Some("gzip")
    );
    assert_eq!(
        actual
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    assert_eq!(
        actual
            .get("request-id")
            .and_then(|value| value.to_str().ok()),
        Some("req_error")
    );
    assert!(!actual.contains_key(CONNECTION));
    assert!(!actual.contains_key("x-hop"));
}

fn protocol_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("request-id", HeaderValue::from_static("req_protocol"));
    headers.insert(
        "anthropic-organization-id",
        HeaderValue::from_static("org_test"),
    );
    headers.insert(
        "anthropic-ratelimit-requests-remaining",
        HeaderValue::from_static("991"),
    );
    headers.insert(
        "anthropic-ratelimit-tokens-remaining",
        HeaderValue::from_static("992"),
    );
    headers.insert(
        "anthropic-ratelimit-input-tokens-remaining",
        HeaderValue::from_static("993"),
    );
    headers.insert(
        "anthropic-ratelimit-output-tokens-remaining",
        HeaderValue::from_static("994"),
    );
    headers.insert(
        "anthropic-ratelimit-requests-reset",
        HeaderValue::from_static("2026-05-20T00:00:01Z"),
    );
    headers.insert(
        "anthropic-ratelimit-tokens-reset",
        HeaderValue::from_static("2026-05-20T00:00:02Z"),
    );
    headers.insert("retry-after", HeaderValue::from_static("7"));
    headers.insert(
        "anthropic-dangerous-direct-browser-access",
        HeaderValue::from_static("true"),
    );
    headers
}

fn gzipped_anthropic_error_body() -> Bytes {
    Bytes::from_static(&[
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 171, 86, 42, 169, 44, 72, 85, 178, 82, 74, 45, 42, 202,
        47, 82, 210, 129, 210, 86, 213, 48, 241, 204, 188, 178, 196, 156, 204, 148, 248, 162, 212,
        194, 210, 212, 226, 146, 120, 152, 186, 220, 212, 226, 226, 196, 116, 144, 138, 194, 210,
        252, 146, 68, 165, 218, 90, 0, 74, 93, 250, 125, 75, 0, 0, 0,
    ])
}

#[derive(Clone)]
struct RecordingHeaderDispatch {
    captured: Arc<Mutex<Vec<HeaderMap>>>,
    response_headers: HeaderMap,
    response_body: Bytes,
}

#[async_trait::async_trait]
impl UpstreamDispatch for RecordingHeaderDispatch {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        self.captured
            .lock()
            .expect("captured headers lock")
            .push(request.headers().clone());
        let mut response = Response::new(Body::from(self.response_body.clone()));
        *response.status_mut() = StatusCode::OK;
        *response.headers_mut() = self.response_headers.clone();
        Ok(response)
    }
}

#[tokio::test]
async fn non_streaming_request_preserves_client_accept_encoding() {
    for body in [
        Bytes::from_static(br#"{"model":"claude-test","stream":false,"messages":[]}"#),
        Bytes::from_static(br#"{"model":"claude-test","messages":[]}"#),
    ] {
        let state = TestState::default();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let mut response_headers = HeaderMap::new();
        response_headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let lifecycle = lifecycle_with_parts(
            TestAuthn::new(state),
            Arc::new(RecordingHeaderDispatch {
                captured: Arc::clone(&captured),
                response_headers,
                response_body: Bytes::from_static(
                    br#"{"type":"message","usage":{"input_tokens":1,"output_tokens":1}}"#,
                ),
            }),
            LifecycleConfig::default(),
        );

        let mut request = messages_request(body);
        request.headers_mut().insert(
            ACCEPT_ENCODING,
            HeaderValue::from_static("gzip, deflate, br"),
        );
        let auth = lifecycle
            .authenticate(request.headers())
            .await
            .expect("test request authenticates");
        let response = lifecycle
            .handle(request, &auth)
            .await
            .expect("lifecycle handles non-streaming request");
        let (status, _, _) = collect_body(response).await;
        assert_eq!(status, StatusCode::OK);

        let sent = captured.lock().expect("captured headers lock");
        assert_eq!(sent.len(), 1);
        assert_eq!(
            sent[0].get(ACCEPT_ENCODING).and_then(|v| v.to_str().ok()),
            Some("gzip, deflate, br")
        );
    }
}

#[tokio::test]
async fn streaming_request_sets_identity_and_relays_gzip_response_with_usage() {
    let sse_plaintext = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-test\",\"usage\":{\"input_tokens\":12,\"output_tokens\":0}}}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":7}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(sse_plaintext.as_bytes())
        .expect("gzip write");
    let compressed = Bytes::from(encoder.finish().expect("gzip finish"));

    let state = TestState::default();
    let captured = Arc::new(Mutex::new(Vec::new()));
    let mut response_headers = HeaderMap::new();
    response_headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    response_headers.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    let test_bus = TestLifecycleBus::new();
    let mut lifecycle_rx = test_bus.bus.attach_lifecycle_assembler(64);
    let lifecycle = lifecycle_with_parts(
        TestAuthn::new(state),
        Arc::new(RecordingHeaderDispatch {
            captured: Arc::clone(&captured),
            response_headers,
            response_body: compressed.clone(),
        }),
        LifecycleConfig::default(),
    )
    .with_event_bus(test_bus.bus_arc());

    let mut request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","stream":true,"messages":[]}"#,
    ));
    request.headers_mut().insert(
        ACCEPT_ENCODING,
        HeaderValue::from_static("gzip, deflate, br"),
    );
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle
        .handle(request, &auth)
        .await
        .expect("lifecycle handles gzipped streaming request");
    let (status, actual_headers, actual_body) = collect_body(response).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        actual_headers
            .get(CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert_eq!(actual_body, compressed);

    let sent = captured.lock().expect("captured headers lock");
    assert_eq!(sent.len(), 1);
    let values: Vec<_> = sent[0]
        .get_all(ACCEPT_ENCODING)
        .iter()
        .map(|v| v.to_str().expect("header value is valid ASCII"))
        .collect();
    assert_eq!(values, vec!["identity"]);

    let mut saw_input_tokens = None;
    let mut saw_output_tokens = None;
    while let Ok(event) = lifecycle_rx.try_recv() {
        if let cc_lb_lifecycle::LifecycleEvent::UsageObserved { usage, .. } = event {
            if usage.input_tokens > 0 {
                saw_input_tokens = Some(usage.input_tokens);
            }
            if usage.output_tokens > 0 {
                saw_output_tokens = Some(usage.output_tokens);
            }
        }
    }
    assert_eq!(saw_input_tokens, Some(12));
    assert_eq!(saw_output_tokens, Some(7));
}

const FIRST_EVENT: &[u8] = b"event: ping\ndata: {\"type\":\"ping\"}\n\n";

/// Sends one event and then keeps the stream open. It compresses when the
/// request allows gzip, and its compressor does not flush after the event.
struct NonFlushingGzipDispatch;

#[async_trait::async_trait]
impl UpstreamDispatch for NonFlushingGzipDispatch {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let gzip = request
            .headers()
            .get(ACCEPT_ENCODING)
            .is_some_and(|value| value.as_bytes().starts_with(b"gzip"));
        let sent = if gzip {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(FIRST_EVENT).expect("gzip write");
            Bytes::from(encoder.get_ref().clone())
        } else {
            Bytes::from_static(FIRST_EVENT)
        };
        let mut response = Response::new(Body::from_stream(async_stream::stream! {
            yield Ok::<_, std::convert::Infallible>(sent);
            std::future::pending::<()>().await;
        }));
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
        if gzip {
            response
                .headers_mut()
                .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        }
        Ok(response)
    }
}

#[tokio::test]
async fn streamed_event_is_not_held_in_an_upstream_compressor() {
    let lifecycle = lifecycle_with_parts(
        TestAuthn::new(TestState::default()),
        Arc::new(NonFlushingGzipDispatch),
        LifecycleConfig::default(),
    );
    let mut request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","stream":true,"messages":[]}"#,
    ));
    request
        .headers_mut()
        .insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip, br"));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let mut body = lifecycle
        .handle(request, &auth)
        .await
        .expect("lifecycle handles streaming request")
        .into_body();

    let first = body
        .frame()
        .await
        .expect("upstream sent a chunk")
        .expect("chunk is relayed")
        .into_data()
        .expect("chunk carries data");
    assert_eq!(first, Bytes::from_static(FIRST_EVENT));
}

#[tokio::test]
async fn streaming_request_without_accept_encoding_gets_none() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let mut response_headers = HeaderMap::new();
    response_headers.insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    let lifecycle = lifecycle_with_parts(
        TestAuthn::new(TestState::default()),
        Arc::new(RecordingHeaderDispatch {
            captured: Arc::clone(&captured),
            response_headers,
            response_body: Bytes::from_static(FIRST_EVENT),
        }),
        LifecycleConfig::default(),
    );
    let request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","stream":true,"messages":[]}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle
        .handle(request, &auth)
        .await
        .expect("lifecycle handles streaming request");
    collect_body(response).await;

    let sent = captured.lock().expect("captured headers lock");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].get(ACCEPT_ENCODING), None);
}
