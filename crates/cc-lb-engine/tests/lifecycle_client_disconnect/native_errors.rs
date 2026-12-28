use super::*;
use client_disconnect_support::{
    assert_responses_failed, assert_stream_failure_once,
    responses_drop_provider_failure_lifecycle_with_kind, responses_replace_lifecycle_with_kind,
    responses_replace_provider_failure_lifecycle_with_kind, sse_json_events,
};

use serde_json::{Value, json};
use std::io::Write as _;

fn assert_local_responses_failure(body: &[u8], response_id: Option<&str>) -> Value {
    let events = sse_json_events(body);
    let (name, failure) = events.last().expect("local failure event");
    assert_eq!(name, "response.failed");
    assert_eq!(failure["type"], "response.failed");
    assert_eq!(
        failure["response"]["id"],
        response_id.map(Value::from).unwrap_or(Value::Null)
    );
    assert_eq!(failure["response"]["status"], "failed");
    assert_eq!(failure["response"]["error"]["code"], "api_error");
    let failure_sequence = failure["sequence_number"]
        .as_u64()
        .expect("local failure sequence");
    let highest_emitted_sequence = events[..events.len() - 1]
        .iter()
        .filter_map(|(_, value)| value["sequence_number"].as_u64())
        .max()
        .unwrap_or(0);
    assert!(
        failure_sequence > highest_emitted_sequence,
        "local failure sequence must follow all emitted events: {events:?}",
    );
    failure.clone()
}

const OUTPUT: &[u8] = b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"sequence_number\":7,\"delta\":\"partial\"}\n\n";
const CREATED: &[u8] = b"event: response.created\ndata: {\"type\":\"response.created\",\"sequence_number\":0,\"response\":{\"id\":\"resp_proxy_test\",\"object\":\"response\",\"status\":\"in_progress\"}}\n\n";

async fn wait_for_terminated(events: &mut tokio::sync::broadcast::Receiver<LifecycleEvent>) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if matches!(
                events.recv().await.expect("lifecycle event delivered"),
                LifecycleEvent::RequestTerminated { .. }
            ) {
                break;
            }
        }
    })
    .await
    .expect("request terminates");
}

struct ContentLengthSseDispatch {
    body: Bytes,
}

#[async_trait]
impl cc_lb_engine::UpstreamDispatch for ContentLengthSseDispatch {
    async fn dispatch(
        &self,
        _request: cc_lb_upstream::SignedRequest,
    ) -> Result<http::Response<Body>, cc_lb_engine::DispatchError> {
        let mut response = http::Response::new(Body::from(self.body.clone()));
        response.headers_mut().insert(
            http::header::CONTENT_TYPE,
            http::HeaderValue::from_static("text/event-stream"),
        );
        response.headers_mut().insert(
            http::header::CONTENT_LENGTH,
            http::HeaderValue::from_str(&self.body.len().to_string())
                .expect("content length header"),
        );
        Ok(response)
    }
}

fn content_length_lifecycle(body: Bytes, bus: &TestLifecycleBus) -> Lifecycle {
    let authn = TestAuthn::new(TestState::default());
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(authn.clone()))
        .principal_view(authn.principal_view.clone())
        .upstream_records(vec![UpstreamRecord {
            id: uuid::Uuid::from_u128(1),
            name: "test-upstream".to_owned(),
            kind: StorageUpstreamKind::OpenaiApiKey,
            base_url: Some(Url::parse("http://upstream.local/").expect("test URL parses")),
            enabled: true,
            api_key_ciphertext: Some(Vec::new()),
            revision: 1,
            ..UpstreamRecord::default()
        }])
        .build();
    Lifecycle::new_with_dynamic_view(
        authn.authn,
        Arc::new(DynamicViewHolder::new(view)),
        Arc::new(ContentLengthSseDispatch { body }),
        LifecycleConfig::default(),
        Arc::new(cc_lb_clock::SystemClock),
    )
    .with_event_bus(bus.bus_arc())
}

fn responses_request() -> http::Request<Bytes> {
    native_request(cc_lb_domain::Provider::Openai, true)
}

fn provider_case(provider: cc_lb_domain::Provider) -> (StorageUpstreamKind, &'static str, Value) {
    match provider {
        cc_lb_domain::Provider::Anthropic => (
            StorageUpstreamKind::AnthropicApiKey,
            "/v1/messages",
            json!({"model":"claude-test","messages":[]}),
        ),
        cc_lb_domain::Provider::Openai => (
            StorageUpstreamKind::OpenaiApiKey,
            "/v1/responses",
            json!({"model":"gpt-test","input":[]}),
        ),
        cc_lb_domain::Provider::Xai | cc_lb_domain::Provider::Muse => {
            unreachable!("fixture excludes xAI and Muse")
        }
        cc_lb_domain::Provider::Gemini => (
            StorageUpstreamKind::GeminiApiKey,
            "/v1beta/models/gemini-test:generateContent",
            json!({"contents":[]}),
        ),
    }
}

fn native_request(provider: cc_lb_domain::Provider, stream: bool) -> http::Request<Bytes> {
    let (_, path, mut value) = provider_case(provider);
    if stream {
        value["stream"] = json!(true);
    }
    let mut request = http::Request::builder()
        .method("POST")
        .uri(path)
        .header("x-api-key", common::managed_api_key())
        .body(Bytes::from(value.to_string()))
        .expect("native request builds");
    request.extensions_mut().insert(ProviderScope(provider));
    request
}

fn assert_http_error(
    provider: cc_lb_domain::Provider,
    status: StatusCode,
    body: &[u8],
    message: &str,
) {
    let value: Value = serde_json::from_slice(body).expect("local HTTP error is JSON");
    assert_eq!(value["error"]["message"], message);
    match provider {
        cc_lb_domain::Provider::Anthropic => {
            assert_eq!(value["type"], "error");
            assert_eq!(value["error"]["type"], "api_error");
        }
        cc_lb_domain::Provider::Openai => {
            assert!(
                value.get("type").is_none(),
                "no Anthropic outer wrapper: {value}"
            );
            assert_eq!(value["error"]["type"], "api_error");
            assert!(
                value["error"].get("param").is_some(),
                "OpenAI param key: {value}"
            );
            assert!(
                value["error"].get("code").is_some(),
                "OpenAI code key: {value}"
            );
        }
        cc_lb_domain::Provider::Xai | cc_lb_domain::Provider::Muse => {
            unreachable!("fixture excludes xAI and Muse")
        }
        cc_lb_domain::Provider::Gemini => {
            assert_eq!(value["error"]["code"], status.as_u16());
            assert_eq!(
                value["error"]["status"],
                if status == StatusCode::INTERNAL_SERVER_ERROR {
                    "INTERNAL"
                } else {
                    "UNAVAILABLE"
                }
            );
        }
    }
}

#[tokio::test]
async fn responses_proxy_failures_preserve_native_terminal_schema_and_accounting()
-> Result<(), Box<dyn std::error::Error>> {
    for fault in [
        "disconnect",
        "absent_id",
        "framing",
        "inspection",
        "decode",
        "transform",
    ] {
        let dir = tempfile::tempdir()?;
        let storage = Arc::new(sqlite_storage(&dir).await?);
        let mut bus =
            TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
        let mut events = lifecycle_receiver(&bus);
        let mut updates = bus.bus.subscribe();
        let known_id = !matches!(fault, "absent_id" | "transform");
        let mut prefix = Vec::new();
        if known_id {
            prefix.extend_from_slice(CREATED);
        }
        prefix.extend_from_slice(OUTPUT);
        let expected_type;
        let dispatch = match fault {
            "disconnect" | "absent_id" => {
                expected_type = "upstream_response_body_error";
                sse_dispatch(
                    StatusCode::OK,
                    upstream_frame_error_after(Bytes::from(prefix.clone())),
                )
            }
            "framing" => {
                expected_type = "upstream_response_framing_error";
                let mut body = prefix.clone();
                body.extend_from_slice(b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\"");
                sse_dispatch(StatusCode::OK, Body::from(body))
            }
            "inspection" => {
                expected_type = "upstream_response_framing_error";
                let mut body = prefix.clone();
                body.extend_from_slice(
                    b"event: response.output_text.delta\ndata: {invalid-json}\n\n",
                );
                sse_dispatch(StatusCode::OK, Body::from(body))
            }
            "decode" => {
                expected_type = "upstream_response_decode_error";
                let mut encoder =
                    flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                encoder.write_all(&prefix)?;
                let compressed = encoder.finish()?;
                encoded_sse_dispatch(
                    StatusCode::OK,
                    Body::from(compressed[..compressed.len() - 8].to_vec()),
                    "gzip",
                )
            }
            "transform" => {
                expected_type = "response_transform_error";
                let mut body = prefix.clone();
                body.extend_from_slice(b"event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"sequence_number\":8,\"delta\":\"not delivered\"}\n\n");
                sse_dispatch(StatusCode::OK, Body::from(body))
            }
            _ => unreachable!(),
        };
        let lifecycle = if fault == "transform" {
            transform_lifecycle_with_kind(dispatch, &bus, StorageUpstreamKind::OpenaiApiKey)
        } else {
            lifecycle_with_upstream_kind(dispatch, &bus, StorageUpstreamKind::OpenaiApiKey)
        };
        // Real response.created ids must bind before relay. SQLite here only
        // persists request events; its upstream FK fixture is not populated.
        let lifecycle = if known_id {
            lifecycle.with_upstream_affinity_store(Arc::new(
                crate::upstream_affinity::MemoryAffinityStore::default(),
            ))
        } else {
            lifecycle
        };
        let request = responses_request();
        let auth = lifecycle.authenticate(request.headers()).await?;
        let response = lifecycle.handle(request, &auth).await?;
        assert_eq!(response.status(), StatusCode::OK, "{fault}");
        let body = response.into_body().collect().await?.to_bytes();
        assert!(
            body.starts_with(&prefix),
            "normal output precedes {fault}: {body:?}"
        );
        let failure = assert_responses_failed(
            &body,
            known_id.then_some("resp_proxy_test"),
            if fault == "transform" { 8 } else { 7 },
        );
        let message = failure["response"]["error"]["message"]
            .as_str()
            .expect("native message");
        assert!(!message.contains("not delivered"));
        assert_stream_failure_once(&mut events, expected_type, 200, "upstream_stream_error").await;
        bus.shutdown().await;
        assert_one_final(&mut updates).await;
        let rows = common::stored_request_events(storage.as_ref()).await?;
        assert_eq!(rows.len(), 1, "one persisted row for {fault}");
        assert_eq!(rows[0].status, 200);
        assert_eq!(rows[0].error_code.as_deref(), Some("upstream_stream_error"));
        assert_eq!(rows[0].upstream_error_type.as_deref(), Some(expected_type));
    }
    Ok(())
}

#[tokio::test]
async fn responses_provider_failed_and_error_events_pass_through_byte_identically()
-> Result<(), Box<dyn std::error::Error>> {
    for terminal in [
        b"event: response.failed\ndata: {\"type\":\"response.failed\",\"sequence_number\":8,\"response\":{\"id\":\"resp_native\",\"object\":\"response\",\"status\":\"failed\",\"error\":{\"code\":\"server_error\",\"message\":\"native provider failure\"}}}\n\n".as_slice(),
        b"event: error\ndata: {\"type\":\"error\",\"sequence_number\":8,\"code\":\"server_error\",\"message\":\"native provider failure\"}\n\n".as_slice(),
    ] {
        let bus = TestLifecycleBus::new();
        let mut events = lifecycle_receiver(&bus);
        let mut raw = OUTPUT.to_vec();
        raw.extend_from_slice(terminal);
        // response.failed may still contain provider-owned response state.
        // Permit that legitimate bind instead of testing an unrelated FK error.
        let lifecycle = lifecycle_with_upstream_kind(sse_dispatch(StatusCode::OK, Body::from(raw.clone())), &bus, StorageUpstreamKind::OpenaiApiKey)
            .with_upstream_affinity_store(Arc::new(
                crate::upstream_affinity::MemoryAffinityStore::default(),
            ));
        let request = responses_request();
        let auth = lifecycle.authenticate(request.headers()).await.expect("request authenticates");
        let response = lifecycle.handle(request, &auth).await.expect("native failure relays");
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.expect("body collects").to_bytes();
        assert_eq!(body.as_ref(), raw.as_slice());
        assert_eq!(sse_json_events(&body).len(), 2);
        assert_error_terminal(&mut events, 200, "upstream_stream_error").await;
    }
    Ok(())
}

#[tokio::test]
async fn responses_provider_failed_before_truncated_gzip_trailer_is_single_native_failure()
-> Result<(), Box<dyn std::error::Error>> {
    let provider_failure = br#"event: response.failed
data: {"type":"response.failed","sequence_number":8,"response":{"id":"resp_proxy_test","object":"response","status":"failed","error":{"code":"rate_limit_exceeded","message":"provider rate limit"}}}

"#;
    let mut plaintext = CREATED.to_vec();
    plaintext.extend_from_slice(OUTPUT);
    plaintext.extend_from_slice(provider_failure);
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&plaintext)?;
    let compressed = encoder.finish()?;
    let truncated = compressed[..compressed.len().saturating_sub(8)].to_vec();

    let dir = tempfile::tempdir()?;
    let storage = Arc::new(sqlite_storage(&dir).await?);
    let mut bus = TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
    let mut events = lifecycle_receiver(&bus);
    let mut updates = bus.bus.subscribe();
    let lifecycle = lifecycle_with_upstream_kind(
        encoded_sse_dispatch(StatusCode::OK, Body::from(truncated), "gzip"),
        &bus,
        StorageUpstreamKind::OpenaiApiKey,
    )
    .with_upstream_affinity_store(Arc::new(
        crate::upstream_affinity::MemoryAffinityStore::default(),
    ));
    let request = responses_request();
    let auth = lifecycle.authenticate(request.headers()).await?;
    let response = lifecycle.handle(request, &auth).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await?.to_bytes();

    assert_eq!(body.as_ref(), plaintext.as_slice());
    let events_json = sse_json_events(&body);
    assert_eq!(
        events_json
            .iter()
            .filter(|(name, _)| name == "response.failed")
            .count(),
        1,
        "provider failure is relayed exactly once: {events_json:?}",
    );
    assert!(
        events_json
            .iter()
            .all(|(_, value)| value["error"]["type"] != "api_error"),
        "truncated provider failure must not gain a synthetic api_error: {events_json:?}",
    );
    let provider_failure = events_json
        .iter()
        .find(|(name, _)| name == "response.failed")
        .map(|(_, value)| value)
        .expect("provider response.failed");
    assert_eq!(
        provider_failure["response"]["error"]["code"],
        "rate_limit_exceeded"
    );
    assert_eq!(
        provider_failure["response"]["error"]["message"],
        "provider rate limit"
    );

    wait_for_terminated(&mut events).await;
    bus.shutdown().await;
    assert_one_final(&mut updates).await;
    let rows = common::stored_request_events(storage.as_ref()).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].upstream_error_message.as_deref(),
        Some("provider rate limit")
    );
    assert_eq!(rows[0].error_code.as_deref(), Some("upstream_stream_error"));
    assert_eq!(
        rows[0].upstream_error_type.as_deref(),
        Some("rate_limit_exceeded")
    );
    assert_eq!(
        rows[0].upstream_body_end.as_deref(),
        Some("decode_error_after_clean_end")
    );
    assert_eq!(
        rows[0].upstream_body_error_cause.as_deref(),
        Some("decode_error")
    );
    assert_eq!(rows[0].upstream_content_encoding.as_deref(), Some("gzip"));
    assert_eq!(
        rows[0].upstream_body_bytes,
        Some(compressed.len() as u64 - 8)
    );
    assert!(rows[0].body_bytes.is_some());
    assert!(rows[0].body_chunk_count.is_some());
    Ok(())
}

#[tokio::test]
async fn responses_provider_failed_before_malformed_complete_keeps_provider_terminal()
-> Result<(), Box<dyn std::error::Error>> {
    let provider_failure = br#"event: response.failed
data: {"type":"response.failed","sequence_number":8,"response":{"id":"resp_proxy_test","object":"response","status":"failed","error":{"code":"rate_limit_exceeded","message":"provider rate limit"}}}

"#;
    let malformed_complete = b"event: response.completed\ndata: {invalid-json}\n\n";
    let mut expected = CREATED.to_vec();
    expected.extend_from_slice(OUTPUT);
    expected.extend_from_slice(provider_failure);
    let mut upstream_body = expected.clone();
    upstream_body.extend_from_slice(malformed_complete);

    let dir = tempfile::tempdir()?;
    let storage = Arc::new(sqlite_storage(&dir).await?);
    let mut bus = TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
    let mut events = lifecycle_receiver(&bus);
    let mut updates = bus.bus.subscribe();
    let lifecycle = lifecycle_with_upstream_kind(
        sse_dispatch(StatusCode::OK, Body::from(upstream_body.clone())),
        &bus,
        StorageUpstreamKind::OpenaiApiKey,
    )
    .with_upstream_affinity_store(Arc::new(
        crate::upstream_affinity::MemoryAffinityStore::default(),
    ));
    let request = responses_request();
    let auth = lifecycle.authenticate(request.headers()).await?;
    let response = lifecycle.handle(request, &auth).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await?.to_bytes();

    assert_eq!(
        body.as_ref(),
        expected.as_slice(),
        "malformed post-terminal event must not replace or append a local failure",
    );
    let failure = assert_responses_failed(&body, Some("resp_proxy_test"), 7);
    assert_eq!(failure["type"], "response.failed");
    assert_eq!(failure["response"]["error"]["code"], "rate_limit_exceeded");
    assert_eq!(
        failure["response"]["error"]["message"],
        "provider rate limit"
    );
    let events_json = sse_json_events(&body);
    assert_eq!(
        events_json
            .iter()
            .filter(|(name, _)| name == "response.failed")
            .count(),
        1,
    );
    assert!(
        events_json.iter().all(|(_, value)| {
            value["error"]["type"] != "api_error"
                && value["response"]["error"]["code"] != "api_error"
        }),
        "provider terminal must not gain a synthetic api_error: {events_json:?}",
    );
    wait_for_terminated(&mut events).await;
    bus.shutdown().await;
    assert_one_final(&mut updates).await;
    let rows = common::stored_request_events(storage.as_ref()).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 200);
    assert_eq!(rows[0].error_code.as_deref(), Some("upstream_stream_error"));
    assert_eq!(
        rows[0].upstream_error_message.as_deref(),
        Some("provider rate limit"),
    );
    assert_eq!(
        rows[0].upstream_error_type.as_deref(),
        Some("rate_limit_exceeded"),
    );
    assert!(rows[0].body_bytes.is_some());
    assert!(rows[0].body_chunk_count.is_some());
    Ok(())
}

#[tokio::test]
async fn responses_provider_failed_before_malformed_complete_with_content_length_keeps_terminal()
-> Result<(), Box<dyn std::error::Error>> {
    let provider_failure = br#"event: response.failed
data: {"type":"response.failed","sequence_number":8,"response":{"id":"resp_proxy_test","object":"response","status":"failed","error":{"code":"rate_limit_exceeded","message":"provider rate limit"}}}

"#;
    let malformed_complete = b"event: response.completed\ndata: {invalid-json}\n\n";
    let mut expected = CREATED.to_vec();
    expected.extend_from_slice(OUTPUT);
    expected.extend_from_slice(provider_failure);
    let mut upstream_body = expected.clone();
    upstream_body.extend_from_slice(malformed_complete);

    let dir = tempfile::tempdir()?;
    let storage = Arc::new(sqlite_storage(&dir).await?);
    let mut bus = TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
    let mut events = lifecycle_receiver(&bus);
    let mut updates = bus.bus.subscribe();
    let lifecycle = content_length_lifecycle(Bytes::from(upstream_body), &bus)
        .with_upstream_affinity_store(Arc::new(
            crate::upstream_affinity::MemoryAffinityStore::default(),
        ));
    let request = responses_request();
    let auth = lifecycle.authenticate(request.headers()).await?;
    let response = lifecycle.handle(request, &auth).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await?.to_bytes();

    assert_eq!(body.as_ref(), expected.as_slice());
    let failure = assert_responses_failed(&body, Some("resp_proxy_test"), 7);
    assert_eq!(failure["type"], "response.failed");
    assert_eq!(failure["response"]["error"]["code"], "rate_limit_exceeded");
    assert_eq!(
        failure["response"]["error"]["message"],
        "provider rate limit"
    );
    let events_json = sse_json_events(&body);
    assert_eq!(
        events_json
            .iter()
            .filter(|(name, _)| name == "response.failed")
            .count(),
        1,
    );
    assert!(events_json.iter().all(|(_, value)| {
        value["error"]["type"] != "api_error" && value["response"]["error"]["code"] != "api_error"
    }));
    wait_for_terminated(&mut events).await;
    bus.shutdown().await;
    assert_one_final(&mut updates).await;
    let rows = common::stored_request_events(storage.as_ref()).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 200);
    assert_eq!(rows[0].error_code.as_deref(), Some("upstream_stream_error"));
    assert_eq!(
        rows[0].upstream_error_message.as_deref(),
        Some("provider rate limit")
    );
    assert_eq!(
        rows[0].upstream_error_type.as_deref(),
        Some("rate_limit_exceeded")
    );
    assert!(rows[0].body_bytes.is_some());
    assert!(rows[0].body_chunk_count.is_some());
    Ok(())
}

#[tokio::test]
async fn responses_provider_failed_before_later_gzip_push_failure_keeps_provider_terminal()
-> Result<(), Box<dyn std::error::Error>> {
    let provider_failure = br#"event: response.failed
data: {"type":"response.failed","sequence_number":8,"response":{"id":"resp_proxy_test","object":"response","status":"failed","error":{"code":"rate_limit_exceeded","message":"provider rate limit"}}}

"#;
    let mut plaintext = CREATED.to_vec();
    plaintext.extend_from_slice(OUTPUT);
    plaintext.extend_from_slice(provider_failure);
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&plaintext)?;
    encoder.flush()?;
    let flushed_prefix = encoder.get_ref().clone();
    let invalid_deflate_payload = vec![0x07];
    let mut upstream_body = flushed_prefix.clone();
    upstream_body.extend_from_slice(&invalid_deflate_payload);
    let first = Bytes::from(flushed_prefix);
    let second = Bytes::from(invalid_deflate_payload);
    let body_stream = async_stream::stream! {
        yield Ok::<Bytes, std::io::Error>(first);
        yield Ok::<Bytes, std::io::Error>(second);
    };

    let dir = tempfile::tempdir()?;
    let storage = Arc::new(sqlite_storage(&dir).await?);
    let mut bus = TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
    let mut events = lifecycle_receiver(&bus);
    let mut updates = bus.bus.subscribe();
    let lifecycle = lifecycle_with_upstream_kind(
        encoded_sse_dispatch(StatusCode::OK, Body::from_stream(body_stream), "gzip"),
        &bus,
        StorageUpstreamKind::OpenaiApiKey,
    )
    .with_upstream_affinity_store(Arc::new(
        crate::upstream_affinity::MemoryAffinityStore::default(),
    ));
    let request = responses_request();
    let auth = lifecycle.authenticate(request.headers()).await?;
    let response = lifecycle.handle(request, &auth).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await?.to_bytes();

    assert_eq!(
        body.as_ref(),
        plaintext.as_slice(),
        "later compressed decode failure must not rewrite provider bytes",
    );
    let failure = assert_responses_failed(&body, Some("resp_proxy_test"), 7);
    assert_eq!(failure["type"], "response.failed");
    assert_eq!(failure["response"]["error"]["code"], "rate_limit_exceeded");
    assert_eq!(
        failure["response"]["error"]["message"],
        "provider rate limit"
    );
    let events_json = sse_json_events(&body);
    assert_eq!(
        events_json
            .iter()
            .filter(|(name, _)| name == "response.failed")
            .count(),
        1,
    );
    assert!(
        events_json.iter().all(|(_, value)| {
            value["error"]["type"] != "api_error"
                && value["response"]["error"]["code"] != "api_error"
        }),
        "provider terminal must not gain a synthetic api_error: {events_json:?}",
    );
    wait_for_terminated(&mut events).await;
    bus.shutdown().await;
    assert_one_final(&mut updates).await;
    let rows = common::stored_request_events(storage.as_ref()).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 200);
    assert_eq!(rows[0].error_code.as_deref(), Some("upstream_stream_error"));
    assert_eq!(
        rows[0].upstream_error_message.as_deref(),
        Some("provider rate limit"),
    );
    assert_eq!(
        rows[0].upstream_error_type.as_deref(),
        Some("rate_limit_exceeded"),
    );
    assert_eq!(rows[0].upstream_content_encoding.as_deref(), Some("gzip"));
    assert_eq!(
        rows[0].upstream_body_end.as_deref(),
        Some("decode_error_mid_body"),
        "the corrupt deflate block must fail decoder.push, not EOF trailer validation",
    );
    assert_eq!(
        rows[0].upstream_body_error_cause.as_deref(),
        Some("decode_error"),
    );
    assert_eq!(
        rows[0].upstream_body_bytes,
        Some(upstream_body.len() as u64),
    );
    assert!(rows[0].body_bytes.is_some());
    assert!(rows[0].body_chunk_count.is_some());
    Ok(())
}

#[tokio::test]
async fn responses_provider_failed_affinity_bind_failure_still_emits_safe_local_failure()
-> Result<(), Box<dyn std::error::Error>> {
    let provider_failure = br#"event: response.failed
data: {"type":"response.failed","sequence_number":8,"response":{"id":"resp_proxy_test","object":"response","status":"failed","error":{"code":"rate_limit_exceeded","message":"provider rate limit"}}}

"#;
    let dir = tempfile::tempdir()?;
    let storage = Arc::new(sqlite_storage(&dir).await?);
    let mut bus = TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
    let mut events = lifecycle_receiver(&bus);
    let mut updates = bus.bus.subscribe();
    let store = Arc::new(crate::upstream_affinity::MemoryAffinityStore::default());
    store.fail_bind("forced affinity store failure");
    // Keep the prefix free of response affinity state so the provider terminal
    // itself is the first event that exercises the failing bind.
    let mut upstream_body = OUTPUT.to_vec();
    upstream_body.extend_from_slice(provider_failure);
    let lifecycle = lifecycle_with_upstream_kind(
        sse_dispatch(StatusCode::OK, Body::from(upstream_body)),
        &bus,
        StorageUpstreamKind::OpenaiApiKey,
    )
    .with_upstream_affinity_store(store);
    let request = responses_request();
    let auth = lifecycle.authenticate(request.headers()).await?;
    let response = lifecycle.handle(request, &auth).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await?.to_bytes();
    let failure = assert_local_responses_failure(&body, Some("resp_proxy_test"));
    assert_eq!(failure["response"]["error"]["code"], "api_error");
    let events_json = sse_json_events(&body);
    assert!(
        events_json.iter().any(|(_, value)| {
            value["response"]["error"]["code"] == "api_error"
                || value["error"]["type"] == "api_error"
        }),
        "affinity bind failure must remain a safe local api_error: {events_json:?}",
    );
    assert!(
        !String::from_utf8_lossy(&body).contains("provider rate limit"),
        "failed affinity bind must not forward provider terminal payload",
    );
    assert!(
        !String::from_utf8_lossy(&body).contains("rate_limit_exceeded"),
        "failed affinity bind must not forward provider error details",
    );
    wait_for_terminated(&mut events).await;
    bus.shutdown().await;
    assert_one_final(&mut updates).await;
    let rows = common::stored_request_events(storage.as_ref()).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 200);
    assert_eq!(rows[0].error_code.as_deref(), Some("upstream_stream_error"));
    Ok(())
}

#[tokio::test]
async fn responses_replace_sse_failure_uses_emitted_sequence_and_identity()
-> Result<(), Box<dyn std::error::Error>> {
    let created = br#"event: response.created
data: {"type":"response.created","sequence_number":0,"response":{"id":"resp_upstream","object":"response","status":"in_progress"}}

"#;
    let delta = br#"event: response.output_text.delta
data: {"type":"response.output_text.delta","sequence_number":7,"response_id":"resp_upstream","delta":"n"}

"#;
    let mut prefix = created.to_vec();
    prefix.extend_from_slice(delta);

    let dir = tempfile::tempdir()?;
    let storage = Arc::new(sqlite_storage(&dir).await?);
    let mut bus = TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
    let mut events = lifecycle_receiver(&bus);
    let mut updates = bus.bus.subscribe();
    let lifecycle = responses_replace_lifecycle_with_kind(
        sse_dispatch(
            StatusCode::OK,
            upstream_frame_error_after(Bytes::from(prefix.clone())),
        ),
        &bus,
        StorageUpstreamKind::OpenaiApiKey,
    )
    .with_upstream_affinity_store(Arc::new(
        crate::upstream_affinity::MemoryAffinityStore::default(),
    ));
    let request = responses_request();
    let auth = lifecycle.authenticate(request.headers()).await?;
    let response = lifecycle.handle(request, &auth).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await?.to_bytes();
    let events_json = sse_json_events(&body);

    let emitted_sequences = events_json
        .iter()
        .filter_map(|(_, value)| value["sequence_number"].as_u64())
        .collect::<Vec<_>>();
    assert_eq!(&emitted_sequences[..3], &[0, 7, 8]);
    assert_eq!(
        events_json
            .iter()
            .filter(|(name, _)| name == "response.failed")
            .count(),
        1,
        "one synthetic failure after transformed output: {events_json:?}",
    );
    let failure = events_json
        .iter()
        .find(|(name, _)| name == "response.failed")
        .map(|(_, value)| value)
        .expect("synthetic response.failed");
    assert_eq!(failure["sequence_number"].as_u64(), Some(9));
    assert_eq!(failure["response"]["id"], "resp_downstream");
    assert_eq!(failure["response"]["error"]["code"], "api_error");
    assert_stream_failure_once(
        &mut events,
        "upstream_response_body_error",
        200,
        "upstream_stream_error",
    )
    .await;
    bus.shutdown().await;
    assert_one_final(&mut updates).await;

    let healthy_created = br#"event: response.created
data: {"type":"response.created","sequence_number":0,"response":{"id":"resp_upstream","object":"response","status":"in_progress"}}

"#;
    let healthy_delta = br#"event: response.output_text.delta
data: {"type":"response.output_text.delta","sequence_number":7,"response_id":"resp_upstream","delta":"n"}

"#;
    let completed = br#"event: response.completed
data: {"type":"response.completed","sequence_number":9,"response":{"id":"resp_upstream","object":"response","status":"completed"}}

"#;
    let mut healthy_body = healthy_created.to_vec();
    healthy_body.extend_from_slice(healthy_delta);
    healthy_body.extend_from_slice(completed);
    let healthy_dir = tempfile::tempdir()?;
    let healthy_storage = Arc::new(sqlite_storage(&healthy_dir).await?);
    let mut healthy_bus =
        TestLifecycleBus::new().with_assembler(healthy_storage as Arc<dyn StorageTrait>);
    let mut healthy_events = lifecycle_receiver(&healthy_bus);
    let mut healthy_updates = healthy_bus.bus.subscribe();
    let healthy_lifecycle = responses_replace_lifecycle_with_kind(
        sse_dispatch(StatusCode::OK, Body::from(healthy_body)),
        &healthy_bus,
        StorageUpstreamKind::OpenaiApiKey,
    )
    .with_upstream_affinity_store(Arc::new(
        crate::upstream_affinity::MemoryAffinityStore::default(),
    ));
    let healthy_request = responses_request();
    let healthy_auth = healthy_lifecycle
        .authenticate(healthy_request.headers())
        .await?;
    let healthy_response = healthy_lifecycle
        .handle(healthy_request, &healthy_auth)
        .await?;
    assert_eq!(healthy_response.status(), StatusCode::OK);
    let healthy_output = healthy_response.into_body().collect().await?.to_bytes();
    let healthy_json = sse_json_events(&healthy_output);
    assert_eq!(
        healthy_json
            .iter()
            .filter(|(name, _)| name == "response.failed")
            .count(),
        0,
        "healthy replacement has no synthetic failure: {healthy_json:?}",
    );
    assert_eq!(
        healthy_json
            .iter()
            .find(|(name, _)| name == "response.completed")
            .map(|(_, value)| value["response"]["id"].as_str()),
        Some(Some("resp_downstream")),
    );
    assert_success_terminal(&mut healthy_events, 200).await;
    healthy_bus.shutdown().await;
    assert_one_final(&mut healthy_updates).await;
    Ok(())
}

#[tokio::test]
async fn responses_replaced_provider_failure_before_malformed_emits_local_failure()
-> Result<(), Box<dyn std::error::Error>> {
    assert_transformed_provider_failure_then_fault(false, true).await
}

#[tokio::test]
async fn responses_replaced_provider_failure_before_body_error_emits_local_failure()
-> Result<(), Box<dyn std::error::Error>> {
    assert_transformed_provider_failure_then_fault(false, false).await
}

#[tokio::test]
async fn responses_dropped_provider_failure_before_malformed_emits_local_failure()
-> Result<(), Box<dyn std::error::Error>> {
    assert_transformed_provider_failure_then_fault(true, true).await
}

#[tokio::test]
async fn responses_dropped_provider_failure_before_body_error_emits_local_failure()
-> Result<(), Box<dyn std::error::Error>> {
    assert_transformed_provider_failure_then_fault(true, false).await
}

async fn assert_transformed_provider_failure_then_fault(
    drop_failure: bool,
    malformed: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let provider_failure = br#"event: response.failed
data: {"type":"response.failed","sequence_number":9,"response":{"id":"resp_proxy_test","object":"response","status":"failed","error":{"code":"rate_limit_exceeded","message":"provider rate limit"}}}

"#;
    let mut upstream = CREATED.to_vec();
    upstream.extend_from_slice(OUTPUT);
    upstream.extend_from_slice(provider_failure);
    let body = if malformed {
        upstream.extend_from_slice(b"event: response.completed\ndata: {invalid-json}\n\n");
        Body::from(upstream.clone())
    } else {
        upstream_frame_error_after(Bytes::from(upstream.clone()))
    };
    let dir = tempfile::tempdir()?;
    let storage = Arc::new(sqlite_storage(&dir).await?);
    let mut bus = TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
    let mut events = lifecycle_receiver(&bus);
    let mut updates = bus.bus.subscribe();
    let dispatcher = sse_dispatch(StatusCode::OK, body);
    let lifecycle = if drop_failure {
        responses_drop_provider_failure_lifecycle_with_kind(
            dispatcher,
            &bus,
            StorageUpstreamKind::OpenaiApiKey,
        )
    } else {
        responses_replace_provider_failure_lifecycle_with_kind(
            dispatcher,
            &bus,
            StorageUpstreamKind::OpenaiApiKey,
        )
    }
    .with_upstream_affinity_store(Arc::new(
        crate::upstream_affinity::MemoryAffinityStore::default(),
    ));
    let request = responses_request();
    let auth = lifecycle.authenticate(request.headers()).await?;
    let response = lifecycle.handle(request, &auth).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await?.to_bytes();
    assert_local_responses_failure(&body, Some("resp_downstream"));
    let parsed = sse_json_events(&body);
    assert_eq!(
        parsed.len(),
        if drop_failure { 4 } else { 5 },
        "only emitted SSE events contribute to the downstream sequence: {parsed:?}",
    );
    assert_eq!(
        parsed
            .iter()
            .filter(|(_, value)| value["delta"] == "provider failure transformed")
            .count(),
        usize::from(!drop_failure),
    );
    assert!(
        !String::from_utf8_lossy(&body).contains("provider rate limit"),
        "the transformed-away provider failure must not leak into downstream failure",
    );
    assert!(
        !String::from_utf8_lossy(&body).contains("rate_limit_exceeded"),
        "only the safe local failure is client-visible",
    );
    // The provider event and the later body fault can produce multiple
    // StreamCompleted observations; only the request terminal is singular.
    assert_error_terminal(&mut events, 200, "upstream_stream_error").await;
    bus.shutdown().await;
    assert_one_final(&mut updates).await;
    let rows = common::stored_request_events(storage.as_ref()).await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, 200);
    let (expected_type, expected_message) = if malformed {
        (
            "upstream_response_framing_error",
            "upstream SSE response could not be safely processed",
        )
    } else {
        ("rate_limit_exceeded", "provider rate limit")
    };
    assert_eq!(rows[0].upstream_error_type.as_deref(), Some(expected_type),);
    assert_eq!(
        rows[0].upstream_error_message.as_deref(),
        Some(expected_message),
    );
    Ok(())
}

#[tokio::test]
async fn chat_completions_disconnect_keeps_generic_error_contract() {
    let first = b"data: {\"id\":\"chatcmpl-test\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n";
    let bus = TestLifecycleBus::new();
    let mut events = lifecycle_receiver(&bus);
    let lifecycle = lifecycle_with_upstream_kind(
        sse_dispatch(
            StatusCode::OK,
            upstream_frame_error_after(Bytes::from_static(first)),
        ),
        &bus,
        StorageUpstreamKind::OpenaiApiKey,
    );
    let mut request = http::Request::builder()
        .method("POST")
        .uri("/v1/chat/completions")
        .header("x-api-key", common::managed_api_key())
        .body(Bytes::from_static(
            br#"{"model":"gpt-test","messages":[],"stream":true}"#,
        ))
        .expect("chat request");
    request
        .extensions_mut()
        .insert(ProviderScope(cc_lb_domain::Provider::Openai));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("request authenticates");
    let response = lifecycle
        .handle(request, &auth)
        .await
        .expect("chat stream relays");
    assert_eq!(response.status(), StatusCode::OK);
    let body = response
        .into_body()
        .collect()
        .await
        .expect("body collects")
        .to_bytes();
    assert!(body.starts_with(first));
    let parsed = sse_json_events(&body);
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[1].0, "error");
    assert_eq!(parsed[1].1["error"]["type"], "api_error");
    assert!(parsed.iter().all(|(name, _)| name != "response.failed"));
    assert_stream_failure_once(
        &mut events,
        "upstream_response_body_error",
        200,
        "upstream_stream_error",
    )
    .await;
}

#[tokio::test]
async fn principal_missing_after_authentication_uses_native_http_errors()
-> Result<(), Box<dyn std::error::Error>> {
    for provider in [
        cc_lb_domain::Provider::Anthropic,
        cc_lb_domain::Provider::Openai,
        cc_lb_domain::Provider::Gemini,
    ] {
        let dir = tempfile::tempdir()?;
        let storage = Arc::new(sqlite_storage(&dir).await?);
        let mut bus =
            TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
        let mut updates = bus.bus.subscribe();
        let mut events = lifecycle_receiver(&bus);
        let (kind, _, _) = provider_case(provider);
        let lifecycle = lifecycle_with_upstream_kind(
            json_dispatch(StatusCode::OK, Bytes::from_static(b"{}")),
            &bus,
            kind,
        );
        let request = native_request(provider, false);
        let auth = lifecycle
            .authenticate(request.headers())
            .await
            .expect("authenticate before principal removal");
        let authn = TestAuthn::new(TestState::default());
        lifecycle.dynamic_view().store(
            DynamicViewBuilder::new(1)
                .signer_factory(Arc::new(authn))
                .principal_view(Arc::new(PrincipalView::from_db(&[], HashMap::new())))
                .build(),
        );
        let response = lifecycle
            .handle(request, &auth)
            .await
            .expect("principal missing handled");
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = response
            .into_body()
            .collect()
            .await
            .expect("body collects")
            .to_bytes();
        assert_http_error(
            provider,
            StatusCode::INTERNAL_SERVER_ERROR,
            &body,
            "authenticated principal is unavailable",
        );
        assert_error_terminal(&mut events, 500, "principal_missing").await;
        bus.shutdown().await;
        assert_one_final(&mut updates).await;
        let rows = common::stored_request_events(storage.as_ref()).await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, 500);
        assert_eq!(rows[0].error_code.as_deref(), Some("principal_missing"));
    }
    Ok(())
}

#[tokio::test]
async fn buffered_truncated_body_and_collected_unreadable_401_use_native_502()
-> Result<(), Box<dyn std::error::Error>> {
    for provider in [
        cc_lb_domain::Provider::Anthropic,
        cc_lb_domain::Provider::Openai,
        cc_lb_domain::Provider::Gemini,
    ] {
        for status in [StatusCode::OK, StatusCode::UNAUTHORIZED] {
            let dir = tempfile::tempdir()?;
            let storage = Arc::new(sqlite_storage(&dir).await?);
            let mut bus =
                TestLifecycleBus::new().with_assembler(storage.clone() as Arc<dyn StorageTrait>);
            let mut updates = bus.bus.subscribe();
            let mut events = lifecycle_receiver(&bus);
            let (kind, _, _) = provider_case(provider);
            let partial = Bytes::from_static(b"{\"secret_partial_upstream_body\":");
            let dispatch = client_disconnect_support::json_body_dispatch(
                status,
                upstream_frame_error_after(partial),
            );
            let lifecycle = client_disconnect_support::lifecycle_with_upstream_kind_and_refresh(
                dispatch, &bus, kind, false,
            );
            let request = native_request(provider, false);
            let auth = lifecycle
                .authenticate(request.headers())
                .await
                .expect("request authenticates");
            let response = lifecycle
                .handle(request, &auth)
                .await
                .expect("unreadable upstream body handled");
            assert_eq!(
                response.status(),
                StatusCode::BAD_GATEWAY,
                "{provider:?} {status}"
            );
            let body = response
                .into_body()
                .collect()
                .await
                .expect("body collects")
                .to_bytes();
            assert_http_error(
                provider,
                StatusCode::BAD_GATEWAY,
                &body,
                "upstream response body could not be read",
            );
            assert!(!String::from_utf8_lossy(&body).contains("secret_partial_upstream_body"));
            if status == StatusCode::OK {
                assert_stream_failure_once(
                    &mut events,
                    "upstream_response_body_error",
                    502,
                    "upstream_stream_error",
                )
                .await;
            } else {
                assert_error_terminal(&mut events, 502, "upstream_5xx").await;
            }
            bus.shutdown().await;
            assert_one_final(&mut updates).await;
            let rows = common::stored_request_events(storage.as_ref()).await?;
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].status, 502);
            assert_eq!(
                rows[0].error_code.as_deref(),
                Some(if status == StatusCode::OK {
                    "upstream_stream_error"
                } else {
                    "upstream_5xx"
                }),
            );
        }
    }
    Ok(())
}
