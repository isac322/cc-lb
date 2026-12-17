use super::*;

use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const RESPONSE_CREATE: &str =
    r#"{"type":"response.create","model":"gpt-4.1","store":false,"input":[]}"#;

async fn spawn_http_error_provider(
    status: u16,
    body: String,
) -> (Url, Arc<AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("provider listener binds");
    let address = listener
        .local_addr()
        .expect("provider listener has an address");
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_for_task = requests.clone();
    let reason = match status {
        401 => "Unauthorized",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        _ => "Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\n\
Content-Type: application/json\r\n\
Content-Length: {}\r\n\
Connection: close\r\n\
Retry-After: 17\r\n\
X-RateLimit-Limit-Requests: 100\r\n\
X-RateLimit-Remaining-Requests: 3\r\n\
X-RateLimit-Reset-Requests: 99\r\n\
X-Provider-Secret: provider-secret-header\r\n\
Set-Cookie: provider-secret-cookie\r\n\r\n{}",
        body.len(),
        body,
    );
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            requests_for_task.fetch_add(1, Ordering::SeqCst);
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            while let Ok(read) = socket.read(&mut chunk).await {
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
                if request.len() >= 64 * 1024 {
                    break;
                }
            }
            let _ = socket.write_all(response.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (
        Url::parse(&format!("http://{address}/")).expect("provider URL parses"),
        requests,
        task,
    )
}

async fn spawn_responses_success_provider() -> (Url, Arc<AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("provider listener binds");
    let address = listener
        .local_addr()
        .expect("provider listener has an address");
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_for_task = requests.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            requests_for_task.fetch_add(1, Ordering::SeqCst);
            let Ok(mut provider) = accept_async(socket).await else {
                continue;
            };
            while let Some(Ok(message)) = provider.next().await {
                if message.is_text() {
                    provider
                        .send(UpstreamMessage::Text(
                            r#"{"type":"response.created","response":{"id":"healthy","store":false}}"#
                                .into(),
                        ))
                        .await
                        .expect("healthy provider sends response");
                    break;
                }
            }
        }
    });
    (
        Url::parse(&format!("http://{address}/")).expect("provider URL parses"),
        requests,
        task,
    )
}

async fn receive_error(client: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>) -> Value {
    let message = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .expect("WebSocket error arrives")
        .expect("WebSocket remains open for the provider error")
        .expect("WebSocket error decodes");
    serde_json::from_str(message.to_text().expect("WebSocket error is text"))
        .expect("WebSocket error is JSON")
}

#[tokio::test]
async fn websocket_handshake_responses_provider_500_opens_local_breaker_after_five_attempts() {
    let (provider_url, requests, provider_task) = spawn_http_error_provider(
        500,
        r#"{"error":{"code":"provider_server_error","message":"provider-body-secret"}}"#
            .to_owned(),
    )
    .await;
    let router = websocket_test_router(
        vec![websocket_upstream(1, "openai", provider_url)],
        TerminalStrategy::FirstPick,
    )
    .await;
    let (proxy_address, proxy_task) = spawn_proxy_router(router).await;
    let (mut client, response) = connect_async(websocket_request(proxy_address))
        .await
        .expect("downstream handshake succeeds");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);

    for attempt in 0..4 {
        client
            .send(UpstreamMessage::Text(RESPONSE_CREATE.into()))
            .await
            .expect("response.create sends");
        let error = receive_error(&mut client).await;
        if attempt < 3 {
            assert_eq!(error["status"], 500, "provider status is preserved");
        } else {
            assert_eq!(error["status"], 502, "the fourth attempt is breaker-open");
            assert_eq!(error["error"]["code"], "upstream_unavailable");
            assert!(error["error"]["message"]
                .as_str()
                .is_some_and(|message| !message.contains("provider-body-secret")));
        }
        let serialized = error.to_string();
        assert!(!serialized.contains("provider-body-secret"));
        assert!(!serialized.contains("provider-secret-header"));
        assert!(!serialized.contains("provider-secret-cookie"));
    }

    assert_eq!(requests.load(Ordering::SeqCst), 3);
    let _ = client.close(None).await;
    proxy_task.abort();
    provider_task.abort();
}

#[tokio::test]
async fn websocket_handshake_responses_provider_401_and_429_preserve_status_and_generic_code() {
    for (status, body) in [
        (
            401,
            r#"{"error":{"code":"provider_auth_failed","message":"provider-body-secret"}}"#,
        ),
        (
            429,
            r#"{"error":{"code":"provider_rate_limited","message":"provider-body-secret"}}"#,
        ),
    ] {
        let (provider_url, requests, provider_task) =
            spawn_http_error_provider(status, body.to_owned()).await;
        let router = websocket_test_router(
            vec![websocket_upstream(1, "openai", provider_url)],
            TerminalStrategy::FirstPick,
        )
        .await;
        let (proxy_address, proxy_task) = spawn_proxy_router(router).await;
        let (mut client, response) = connect_async(websocket_request(proxy_address))
            .await
            .expect("downstream handshake succeeds");
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);

        for _ in 0..6 {
            client
                .send(UpstreamMessage::Text(RESPONSE_CREATE.into()))
                .await
                .expect("response.create sends");
            let error = receive_error(&mut client).await;
            assert_eq!(error["status"], status);
            assert_eq!(error["error"]["code"], "upstream_unavailable");
            assert_ne!(error["error"]["code"], "authentication_error");
            assert_eq!(error["headers"]["retry-after"], "17");
            assert_eq!(error["headers"]["x-ratelimit-limit-requests"], "100");
            assert_eq!(error["headers"]["x-ratelimit-remaining-requests"], "3");
            assert_eq!(error["headers"]["x-ratelimit-reset-requests"], "99");
            assert!(error.get("body").is_none());
            assert!(error["headers"].get("authorization").is_none());
            assert!(error["headers"].get("cookie").is_none());
            assert!(error["headers"].get("set-cookie").is_none());
            let serialized = error.to_string();
            assert!(!serialized.contains("provider-body-secret"));
            assert!(!serialized.contains("provider-secret-header"));
            assert!(!serialized.contains("provider-secret-cookie"));
            assert!(!serialized.contains("set-cookie"));
            assert!(!serialized.contains("authorization"));
            assert!(!serialized.contains("cookie"));
        }

        assert_eq!(requests.load(Ordering::SeqCst), 6);
        let _ = client.close(None).await;
        proxy_task.abort();
        provider_task.abort();
    }
}

#[tokio::test]
async fn xai_websocket_handshake_preserves_upstream_credential_rejection_status() {
    for status in [401, 403] {
        let (url, requests, provider_task) =
            spawn_http_error_provider(status, r#"{"error":"provider-body-secret"}"#.to_owned())
                .await;
        let mut record = websocket_upstream(1, "xai", url);
        record.kind = UpstreamKind::XaiApiKey;
        let router = websocket_test_router(vec![record], TerminalStrategy::FirstPick).await;
        let (address, proxy_task) = spawn_proxy_router(router).await;
        let (mut client, _) = connect_async(xai_websocket_request(address)).await.unwrap();
        client
            .send(UpstreamMessage::Text(
                r#"{"type":"response.create","model":"grok-4","input":[]}"#.into(),
            ))
            .await
            .unwrap();
        let error = receive_error(&mut client).await;
        assert_eq!(error["status"], status);
        assert_eq!(error["error"]["code"], "upstream_unavailable");
        assert!(!error.to_string().contains("provider-body-secret"));
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        proxy_task.abort();
        provider_task.abort();
    }
}

#[tokio::test]
async fn websocket_handshake_responses_candidate_loop_falls_back_after_provider_401_and_500() {
    for status in [401, 500] {
        let (first_url, first_requests, first_task) = spawn_http_error_provider(
            status,
            r#"{"error":{"code":"provider_rejected","message":"provider-body-secret"}}"#
                .to_owned(),
        )
        .await;
        let first_port = first_url.port().expect("first provider URL has a port");
        let second_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fallback listener binds");
        let second_address = second_listener
            .local_addr()
            .expect("fallback listener has an address");
        let second_task = tokio::spawn(async move {
            let (socket, _) = second_listener
                .accept()
                .await
                .expect("fallback connection arrives");
            let mut provider = accept_async(socket)
                .await
                .expect("fallback WebSocket handshake succeeds");
            let create = provider
                .next()
                .await
                .expect("fallback receives response.create")
                .expect("fallback response.create decodes");
            assert!(create
                .to_text()
                .expect("fallback create is text")
                .contains("response.create"));
            provider
                .send(UpstreamMessage::Text(
                    r#"{"type":"response.created","response":{"id":"fallback","store":false}}"#
                        .into(),
                ))
                .await
                .expect("fallback sends a response");
            while provider.next().await.is_some() {}
        });
        let first = websocket_upstream(
            1,
            "first-openai",
            Url::parse(&format!("http://localhost:{first_port}/"))
                .expect("first provider URL parses"),
        );
        let second = websocket_upstream(
            2,
            "second-openai",
            Url::parse(&format!("http://127.0.0.1:{}/", second_address.port()))
                .expect("fallback provider URL parses"),
        );
        let router = websocket_test_router(vec![first, second], TerminalStrategy::FirstPick).await;
        let (proxy_address, proxy_task) = spawn_proxy_router(router).await;
        let (mut client, response) = connect_async(websocket_request(proxy_address))
            .await
            .expect("downstream handshake succeeds");
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        client
            .send(UpstreamMessage::Text(RESPONSE_CREATE.into()))
            .await
            .expect("response.create sends");
        let message = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .expect("fallback response arrives")
            .expect("fallback keeps downstream open")
            .expect("fallback response decodes");
        assert_eq!(
            message,
            UpstreamMessage::Text(
                r#"{"type":"response.created","response":{"id":"fallback","store":false}}"#
                    .into(),
            )
        );
        assert_eq!(first_requests.load(Ordering::SeqCst), 1);
        let _ = client.close(None).await;
        proxy_task.abort();
        first_task.abort();
        let _ = tokio::time::timeout(Duration::from_secs(5), second_task).await;
    }
}

#[tokio::test]
async fn websocket_handshake_responses_same_host_breakers_are_scoped_to_upstream() {
    let (failing_url, failing_requests, failing_task) = spawn_http_error_provider(
        500,
        r#"{"error":{"code":"provider_server_error","message":"provider-body-secret"}}"#
            .to_owned(),
    )
    .await;
    let (healthy_url, healthy_requests, healthy_task) = spawn_responses_success_provider().await;
    let failing = websocket_upstream(1, "failing-credential", failing_url);
    let healthy = websocket_upstream(2, "healthy-credential", healthy_url);
    let state = websocket_test_state(
        vec![failing],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(WebSocketTestSignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let router = proxy_router(state.clone(), 30);
    let (proxy_address, proxy_task) = spawn_proxy_router(router).await;

    for _ in 0..3 {
        let (mut client, response) = connect_async(websocket_request(proxy_address))
            .await
            .expect("downstream handshake succeeds");
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        client
            .send(UpstreamMessage::Text(RESPONSE_CREATE.into()))
            .await
            .expect("response.create sends");
        let error = receive_error(&mut client).await;
        assert_eq!(error["status"], 500);
        let _ = client.close(None).await;
    }
    assert_eq!(failing_requests.load(Ordering::SeqCst), 3);

    replace_websocket_upstreams(&state, vec![healthy]);
    for _ in 0..10 {
        let (mut client, response) = connect_async(websocket_request(proxy_address))
            .await
            .expect("healthy downstream handshake succeeds");
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        client
            .send(UpstreamMessage::Text(RESPONSE_CREATE.into()))
            .await
            .expect("response.create sends");
        let message = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .expect("healthy response arrives")
            .expect("healthy downstream remains open")
            .expect("healthy response decodes");
        assert_eq!(
            message,
            UpstreamMessage::Text(
                r#"{"type":"response.created","response":{"id":"healthy","store":false}}"#
                    .into(),
            )
        );
        let _ = client.close(None).await;
    }
    assert_eq!(healthy_requests.load(Ordering::SeqCst), 10);
    proxy_task.abort();
    failing_task.abort();
    healthy_task.abort();
}

#[tokio::test]
async fn websocket_handshake_candidate_loop_caps_attempts_at_three_and_skips_open_breakers() {
    let mut failing_tasks = Vec::new();
    let mut failing_requests = Vec::new();
    let mut upstreams = Vec::new();
    for idx in 1..=5_u128 {
        let (url, reqs, task) = spawn_http_error_provider(
            500,
            r#"{"error":{"code":"provider_server_error","message":"provider-body-secret"}}"#
                .to_owned(),
        )
        .await;
        failing_requests.push(reqs);
        failing_tasks.push(task);
        upstreams.push(websocket_upstream(
            idx,
            &format!("failing-{idx}"),
            url,
        ));
    }

    let router = websocket_test_router(upstreams.clone(), TerminalStrategy::FirstPick).await;
    let (proxy_address, proxy_task) = spawn_proxy_router(router).await;
    let (mut client, response) = connect_async(websocket_request(proxy_address))
        .await
        .expect("downstream handshake succeeds");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);

    client
        .send(UpstreamMessage::Text(RESPONSE_CREATE.into()))
        .await
        .expect("response.create sends");
    let error = receive_error(&mut client).await;
    assert_eq!(error["status"], 500);
    assert_eq!(error["error"]["code"], "upstream_unavailable");

    let counts: Vec<usize> = failing_requests
        .iter()
        .map(|reqs| reqs.load(Ordering::SeqCst))
        .collect();
    assert_eq!(
        counts,
        vec![1, 1, 1, 0, 0],
        "single dispatch must attempt at most 3 distinct upstreams"
    );

    let _ = client.close(None).await;
    proxy_task.abort();
    for task in failing_tasks {
        task.abort();
    }

    // Now test open-breaker skipping: trip local breakers on upstreams 1..=3, keep 4th healthy.
    let (healthy_url, healthy_requests, healthy_task) = spawn_responses_success_provider().await;
    let (dead_url, dead_requests, dead_task) = spawn_http_error_provider(
        500,
        r#"{"error":{"code":"provider_server_error","message":"provider-body-secret"}}"#
            .to_owned(),
    )
    .await;
    let state = websocket_test_state(
        vec![
            websocket_upstream(101, "tripped-1", dead_url.clone()),
            websocket_upstream(102, "tripped-2", dead_url.clone()),
            websocket_upstream(103, "tripped-3", dead_url),
            websocket_upstream(104, "healthy-4", healthy_url),
        ],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(WebSocketTestSignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    for id in [101_u128, 102, 103] {
        for _ in 0..state.breaker_config.failures_to_open {
            state.lifecycle.record_upstream_overload(
                Uuid::from_u128(id),
                None,
                cc_lb_engine::HealthDegradationReason::WsHandshakeError,
            );
        }
    }
    let router = proxy_router(state, 30);
    let (proxy_address, proxy_task) = spawn_proxy_router(router).await;
    let (mut client, _) = connect_async(websocket_request(proxy_address))
        .await
        .expect("downstream handshake succeeds");
    client
        .send(UpstreamMessage::Text(RESPONSE_CREATE.into()))
        .await
        .expect("response.create sends");
    let message = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .expect("healthy 4th candidate responds after skipping open breakers")
        .expect("downstream stays open")
        .expect("response decodes");
    assert_eq!(
        message,
        UpstreamMessage::Text(
            r#"{"type":"response.created","response":{"id":"healthy","store":false}}"#.into(),
        )
    );
    assert_eq!(
        dead_requests.load(Ordering::SeqCst),
        0,
        "open-breaker candidates must be skipped without contacting upstream"
    );
    assert_eq!(healthy_requests.load(Ordering::SeqCst), 1);

    let _ = client.close(None).await;
    proxy_task.abort();
    dead_task.abort();
    healthy_task.abort();
}

#[tokio::test]
async fn websocket_handshake_candidate_loop_enforces_total_connect_budget() {
    let mut listeners = Vec::new();
    let mut upstreams = Vec::new();
    let accepted = Arc::new(AtomicUsize::new(0));
    let mut accept_tasks = Vec::new();
    for idx in 1..=3_u128 {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("hanging listener binds");
        let addr = listener.local_addr().expect("addr");
        let accepted_clone = accepted.clone();
        let (tx_hold, rx_hold) = tokio::sync::oneshot::channel::<()>();
        listeners.push(tx_hold);
        accept_tasks.push(tokio::spawn(async move {
            let Ok((socket, _)) = listener.accept().await else {
                return;
            };
            accepted_clone.fetch_add(1, Ordering::SeqCst);
            let _ = rx_hold.await;
            drop(socket);
        }));
        upstreams.push(websocket_upstream(
            idx,
            &format!("hanging-{idx}"),
            Url::parse(&format!("http://{addr}/")).expect("url"),
        ));
    }

    let state = websocket_test_state(
        upstreams,
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(WebSocketTestSignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let headers = {
        let mut h = HeaderMap::new();
        h.insert(
            "x-api-key",
            HeaderValue::from_str(TEST_KEY.plaintext.as_str())
                .expect("fixture key is a valid header value"),
        );
        h
    };
    let auth = state
        .lifecycle
        .authenticate(&headers)
        .await
        .expect("fixture key authenticates");
    let mut gateway = cc_lb_engine::responses_websocket::ResponsesWebSocketGateway::new(
        state.lifecycle.clone(),
        &auth,
        headers,
        state.body_caps.messages,
        8,
    );
    let dispatch = gateway
        .client_message(auth, Bytes::from_static(RESPONSE_CREATE.as_bytes()))
        .await
        .expect("client message admits")
        .expect("dispatch returned");
    assert_eq!(dispatch.candidates.len(), 3);

    let (events, _event_rx) = tokio::sync::mpsc::channel(8);
    let mut connections = HashMap::new();
    let mut next_connection_id = 1;
    let started = std::time::Instant::now();
    let (_ready, errors) = responses_websocket::dispatch_responses_websocket_with_limits(
        &mut gateway,
        dispatch,
        &state,
        &mut connections,
        &events,
        &mut next_connection_id,
        8,
        Duration::from_millis(250),
        Duration::from_millis(450),
        3,
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].status, 504);
    assert_eq!(errors[0].code, "upstream_unavailable");
    assert!(
        elapsed < Duration::from_secs(3),
        "total connect budget must bound aggregate latency, took {elapsed:?}"
    );
    assert_eq!(
        accepted.load(Ordering::SeqCst),
        2,
        "third candidate must not be attempted once total connect budget expires"
    );

    drop(listeners);
    for task in accept_tasks {
        task.abort();
    }
}

async fn subscription_websocket_state(
    records: Vec<UpstreamRecord>,
    quota_cache: Arc<crate::subscription_quota_cache::SubscriptionQuotaCache>,
) -> ProxyState {
    let clock: ClockHandle = Arc::new(cc_lb_clock::SystemClock);
    let sqlite = Arc::new(
        cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
            .await
            .expect("in-memory storage opens"),
    );
    let storage: Arc<dyn Storage> = sqlite;
    let builtin_authn = Arc::new(BuiltinAuthn::new(
        Arc::new(KeyStore::new(Arc::new(FixtureKeyStore))),
        clock.clone(),
    ));
    let filter: Arc<dyn cc_lb_routing::FilterPlugin> = Arc::new(
        cc_lb_routing_eval::builtin_filters::subscription_preference::SubscriptionPreferenceFilter::with_clock(
            clock.clone(),
        ),
    );
    let principal_view = Arc::new(PrincipalView::for_tests(
        TEST_PRINCIPAL,
        true,
        vec!["*".to_owned()],
        Vec::new(),
        HashMap::from([(
            TEST_PRINCIPAL.to_owned(),
            (
                Some(Arc::new(RouterPipelineCache {
                    user_filters: vec![filter],
                    terminal: TerminalStrategy::FirstPick,
                    instantiation_error: None,
                    provider_filters: None,
                })),
                DialectCache::Inherit,
            ),
        )]),
    ));
    let dynamic_view = Arc::new(DynamicViewHolder::new(
        cc_lb_control::dynamic_view::DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(WebSocketTestSignerFactory))
            .principal_view(principal_view)
            .subscription_quota_cache(quota_cache)
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(records)
            .build(),
    ));
    let lifecycle = Arc::new(Lifecycle::new_with_dynamic_view(
        builtin_authn.clone(),
        dynamic_view.clone(),
        make_default_dispatcher(50),
        LifecycleConfig::default(),
        clock.clone(),
    ));
    ProxyState {
        lifecycle,
        body_caps: RequestBodyCaps {
            messages: 1024 * 1024,
            files: 1024 * 1024,
        },
        server_state: Arc::new(ServerStateHandle::new_starting()),
        start_time: Instant::now(),
        drain_controller: DrainController::new(),
        aead: Arc::new(AeadService::from_master_key([0; 32])),
        storage,
        dynamic_view,
        clock,
        breaker_config: BreakerRuntimeConfig::default(),
        websocket_bulkheads: Arc::new(BulkheadRegistry::new()),
        websocket_bulkhead_config: BulkheadRuntimeConfig {
            max_conns_per_upstream: 50,
            semaphore_permits: 100,
            acquire_timeout: Duration::from_secs(1),
        },
        dns_resolver: cc_lb_engine::MetricDnsResolver::new(
            &cc_lb_engine::dns_cache::DnsResolverConfig::default(),
        )
        .expect("default DNS resolver builds"),
        upstream_connect_timeout: Duration::from_secs(30),
        federation_service: None,
    }
}

fn seed_subscription_quota(
    quota_cache: &crate::subscription_quota_cache::SubscriptionQuotaCache,
    upstream_id: Uuid,
    utilization_5h: f64,
    utilization_7d: f64,
    exhausted: bool,
) {
    use cc_lb_storage_api::{
        SubscriptionQuotaSample, SubscriptionQuotaSampleKind, SubscriptionQuotaSource,
        SubscriptionQuotaStatus, SubscriptionQuotaWindow,
    };
    let now_secs = cc_lb_clock::unix_secs(std::time::SystemTime::now());
    let now_ms = now_secs * 1_000;
    for (window, utilization, reset_offset) in [
        (SubscriptionQuotaWindow::FiveHour, utilization_5h, 1_800),
        (SubscriptionQuotaWindow::SevenDay, utilization_7d, 86_400),
    ] {
        quota_cache.upsert_observation(
            upstream_id,
            &SubscriptionQuotaSample {
                upstream_id,
                window,
                source: SubscriptionQuotaSource::Header,
                sample_kind: SubscriptionQuotaSampleKind::Sample,
                observed_at_unix_millis: now_ms,
                sample_id: Uuid::new_v4(),
                utilization: Some(utilization),
                status: Some(if exhausted && window == SubscriptionQuotaWindow::SevenDay {
                    SubscriptionQuotaStatus::Rejected
                } else {
                    SubscriptionQuotaStatus::Allowed
                }),
                resets_at_unix_secs: Some(now_secs + reset_offset),
                surpassed_threshold: None,
                representative_claim: None,
                fallback_percentage: None,
                fallback_available: None,
                overage_in_use: None,
                overage_period_monthly_utilization: None,
                upgrade_paths: None,
                disabled_reason: None,
                extra_usage_enabled: None,
                extra_usage_monthly_limit: None,
                extra_usage_used_credits: None,
                credits: None,
                ingested_at_unix_millis: now_ms,
            },
        );
    }
}

#[tokio::test]
async fn websocket_handshake_public_reserves_final_attempt_for_api_key_and_codex_stays_oauth_only()
 {
    let mut failing_tasks = Vec::new();
    let mut failing_requests = Vec::new();
    let mut records = Vec::new();
    let quota_cache = Arc::new(crate::subscription_quota_cache::SubscriptionQuotaCache::new());

    for (idx, util) in [(1_u128, 0.05), (2, 0.10), (3, 0.20), (4, 0.30)] {
        let (url, reqs, task) = spawn_http_error_provider(
            429,
            r#"{"error":{"code":"rate_limit_exceeded","message":"rate limited"}}"#.to_owned(),
        )
        .await;
        let mut up = websocket_upstream(idx, &format!("oauth-{idx}"), url);
        up.kind = UpstreamKind::OpenaiOauth;
        seed_subscription_quota(&quota_cache, up.id, util, util, false);
        failing_requests.push(reqs);
        failing_tasks.push(task);
        records.push(up);
    }
    let (healthy_url, healthy_requests, healthy_task) = spawn_responses_success_provider().await;
    let api_key = websocket_upstream(10, "openai-api-key", healthy_url);
    records.push(api_key);

    // 1. Public `/v1/responses`: open breaker on oauth-1 is skipped; oauth-2 and oauth-3 fail 429;
    //    attempt 3 is reserved for the API key instead of trying oauth-4.
    let state = subscription_websocket_state(records.clone(), quota_cache.clone()).await;
    for _ in 0..state.breaker_config.failures_to_open {
        state.lifecycle.record_upstream_overload(
            Uuid::from_u128(1),
            None,
            cc_lb_engine::HealthDegradationReason::WsHandshakeError,
        );
    }
    let router = proxy_router(state, 30);
    let (proxy_address, proxy_task) = spawn_proxy_router(router).await;
    let mut req = websocket_request(proxy_address);
    *req.uri_mut() = format!("ws://{proxy_address}/openai/v1/responses")
        .parse()
        .expect("public WS URI parses");
    let (mut client, _) = connect_async(req).await.expect("public WS connects");
    client
        .send(UpstreamMessage::Text(
            r#"{"type":"response.create","model":"gpt-6.2-sol","store":false,"input":[]}"#.into(),
        ))
        .await
        .expect("create sends");
    let message = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .expect("public API-key fallback responds")
        .expect("stream stays open")
        .expect("response decodes");
    let created: Value =
        serde_json::from_str(message.to_text().expect("text frame")).expect("json");
    assert_eq!(created["response"]["id"], "healthy");
    assert_eq!(failing_requests[0].load(Ordering::SeqCst), 0);
    assert_eq!(failing_requests[1].load(Ordering::SeqCst), 1);
    assert_eq!(failing_requests[2].load(Ordering::SeqCst), 1);
    assert_eq!(failing_requests[3].load(Ordering::SeqCst), 0);
    assert_eq!(healthy_requests.load(Ordering::SeqCst), 1);
    let _ = client.close(None).await;
    proxy_task.abort();

    // 2. Native Codex `/openai/backend-api/codex/responses` stays OAuth-only.
    let codex_state = subscription_websocket_state(records, quota_cache).await;
    let codex_router = proxy_router(codex_state, 30);
    let (codex_proxy, codex_task) = spawn_proxy_router(codex_router).await;
    let mut codex_req = websocket_request(codex_proxy);
    *codex_req.uri_mut() = format!("ws://{codex_proxy}/openai/backend-api/codex/responses")
        .parse()
        .expect("codex WS URI parses");
    let (mut codex_client, _) = connect_async(codex_req).await.expect("codex WS connects");
    codex_client
        .send(UpstreamMessage::Text(
            r#"{"type":"response.create","model":"gpt-6.2-sol","store":false,"input":[]}"#.into(),
        ))
        .await
        .expect("codex create sends");
    let err = receive_error(&mut codex_client).await;
    assert_eq!(err["status"], 429);
    assert_eq!(
        healthy_requests.load(Ordering::SeqCst),
        1,
        "native Codex must never fall back to API-key upstream"
    );
    let _ = codex_client.close(None).await;
    codex_task.abort();

    for task in failing_tasks {
        task.abort();
    }
    healthy_task.abort();
}

#[tokio::test]
async fn websocket_handshake_fallback_skips_freshly_exhausted_oauth_on_connect_and_reuse() {
    // Part A: New-connect fallback on native Codex skips an OAuth candidate whose quota becomes
    // exhausted after turn admission without burning an attempt slot.
    {
        let quota_cache = Arc::new(crate::subscription_quota_cache::SubscriptionQuotaCache::new());

        let accepted_first = Arc::new(tokio::sync::Notify::new());
        let release_first = Arc::new(tokio::sync::Notify::new());
        let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr1 = listener1.local_addr().unwrap();
        let accepted_first_task = accepted_first.clone();
        let release_first_task = release_first.clone();
        let reqs1 = Arc::new(AtomicUsize::new(0));
        let reqs1_task = reqs1.clone();
        let task1 = tokio::spawn(async move {
            while let Ok((socket, _)) = listener1.accept().await {
                reqs1_task.fetch_add(1, Ordering::SeqCst);
                accepted_first_task.notify_one();
                release_first_task.notified().await;
                drop(socket);
            }
        });

        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let reqs2 = Arc::new(AtomicUsize::new(0));
        let reqs2_task = reqs2.clone();
        let task2 = tokio::spawn(async move {
            while let Ok((socket, _)) = listener2.accept().await {
                reqs2_task.fetch_add(1, Ordering::SeqCst);
                drop(socket);
            }
        });

        let (url3, reqs3, task3) = spawn_responses_success_provider().await;

        let mut up1 =
            websocket_upstream(1, "oauth-1", Url::parse(&format!("http://{addr1}/")).unwrap());
        up1.kind = UpstreamKind::OpenaiOauth;
        let mut up2 =
            websocket_upstream(2, "oauth-2", Url::parse(&format!("http://{addr2}/")).unwrap());
        up2.kind = UpstreamKind::OpenaiOauth;
        let mut up3 = websocket_upstream(3, "oauth-3", url3);
        up3.kind = UpstreamKind::OpenaiOauth;

        seed_subscription_quota(&quota_cache, up1.id, 0.05, 0.05, false);
        seed_subscription_quota(&quota_cache, up2.id, 0.10, 0.10, false);
        seed_subscription_quota(&quota_cache, up3.id, 0.30, 0.30, false);

        let state = subscription_websocket_state(vec![up1, up2.clone(), up3], quota_cache.clone()).await;
        let headers = {
            let mut h = HeaderMap::new();
            h.insert("x-api-key", HeaderValue::from_str(TEST_KEY.plaintext.as_str()).unwrap());
            h
        };
        let auth = state.lifecycle.authenticate(&headers).await.unwrap();
        let mut gateway = cc_lb_engine::responses_websocket::ResponsesWebSocketGateway::new(
            state.lifecycle.clone(),
            &auth,
            headers,
            state.body_caps.messages,
            8,
        )
        .with_codex_backend(true);

        let d1 = gateway
            .client_message(
                auth,
                Bytes::from_static(
                    br#"{"type":"response.create","model":"gpt-6.2-sol","stream_id":"main","store":false,"input":[]}"#,
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d1.candidates.len(), 3);

        let quota_clone = quota_cache.clone();
        let up2_id = up2.id;
        let coordinator = tokio::spawn(async move {
            accepted_first.notified().await;
            seed_subscription_quota(&quota_clone, up2_id, 0.0, 1.0, true);
            release_first.notify_one();
        });

        let (events, _event_rx) = tokio::sync::mpsc::channel(16);
        let mut connections = HashMap::new();
        let mut next_conn_id = 1;
        let (_ready, errs) = responses_websocket::dispatch_responses_websocket_with_limits(
            &mut gateway,
            d1,
            &state,
            &mut connections,
            &events,
            &mut next_conn_id,
            8,
            Duration::from_secs(5),
            Duration::from_secs(5),
            2,
        )
        .await;
        coordinator.await.unwrap();
        assert!(
            errs.is_empty(),
            "fallback must skip freshly exhausted oauth-2 and succeed on oauth-3 within max_attempts=2: {errs:?}"
        );
        assert_eq!(reqs1.load(Ordering::SeqCst), 1);
        assert_eq!(
            reqs2.load(Ordering::SeqCst),
            0,
            "freshly exhausted oauth-2 fallback must never be contacted"
        );
        assert_eq!(reqs3.load(Ordering::SeqCst), 1);

        task1.abort();
        task2.abort();
        task3.abort();
    }

    // Part B: Reused-socket fallback on public WS revalidates eligibility before reusing an open
    // socket and skips to the next candidate when that upstream becomes ineligible mid-flight.
    {
        let quota_cache = Arc::new(crate::subscription_quota_cache::SubscriptionQuotaCache::new());

        let accepted_b = Arc::new(tokio::sync::Notify::new());
        let release_b = Arc::new(tokio::sync::Notify::new());
        let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr1 = listener1.local_addr().unwrap();
        let accepted_b_task = accepted_b.clone();
        let release_b_task = release_b.clone();
        let reqs1 = Arc::new(AtomicUsize::new(0));
        let reqs1_task = reqs1.clone();
        let task1 = tokio::spawn(async move {
            while let Ok((socket, _)) = listener1.accept().await {
                reqs1_task.fetch_add(1, Ordering::SeqCst);
                accepted_b_task.notify_one();
                release_b_task.notified().await;
                drop(socket);
            }
        });

        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let creates2 = Arc::new(AtomicUsize::new(0));
        let creates2_task = creates2.clone();
        let task2 = tokio::spawn(async move {
            let (socket, _) = listener2.accept().await.unwrap();
            let mut ws = accept_async(socket).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                if msg.is_text() {
                    creates2_task.fetch_add(1, Ordering::SeqCst);
                    ws.send(UpstreamMessage::Text(
                        r#"{"type":"response.created","response":{"id":"api2-turn1","store":false}}"#
                            .into(),
                    ))
                    .await
                    .unwrap();
                    ws.send(UpstreamMessage::Text(
                        r#"{"type":"response.completed","response":{"id":"api2-turn1","status":"completed","usage":{"input_tokens":1,"output_tokens":1}}}"#
                            .into(),
                    ))
                    .await
                    .unwrap();
                }
            }
        });

        let (url3, reqs3, task3) = spawn_responses_success_provider().await;

        let mut up1 =
            websocket_upstream(1, "oauth-1", Url::parse(&format!("http://{addr1}/")).unwrap());
        up1.kind = UpstreamKind::OpenaiOauth;
        up1.enabled = false;
        let mut up2 = websocket_upstream(
            2,
            "api-key-2",
            Url::parse(&format!("http://{addr2}/")).unwrap(),
        );
        up2.kind = UpstreamKind::OpenaiApiKey;
        let mut up3 = websocket_upstream(3, "api-key-3", url3);
        up3.kind = UpstreamKind::OpenaiApiKey;
        up3.enabled = false;

        seed_subscription_quota(&quota_cache, up1.id, 0.05, 0.05, false);

        let state = subscription_websocket_state(
            vec![up1.clone(), up2.clone(), up3.clone()],
            quota_cache,
        )
        .await;
        let headers = {
            let mut h = HeaderMap::new();
            h.insert("x-api-key", HeaderValue::from_str(TEST_KEY.plaintext.as_str()).unwrap());
            h
        };
        let auth = state.lifecycle.authenticate(&headers).await.unwrap();
        let mut gateway = cc_lb_engine::responses_websocket::ResponsesWebSocketGateway::new(
            state.lifecycle.clone(),
            &auth,
            headers,
            state.body_caps.messages,
            8,
        );

        let (events, mut event_rx) = tokio::sync::mpsc::channel(16);
        let mut connections = HashMap::new();
        let mut next_conn_id = 1;

        let d1 = gateway
            .client_message(
                auth.clone(),
                Bytes::from_static(
                    br#"{"type":"response.create","model":"gpt-6.2-sol","store":false,"input":[]}"#,
                ),
            )
            .await
            .unwrap()
            .unwrap();
        let (ready1, errs1) = responses_websocket::dispatch_responses_websocket_with_limits(
            &mut gateway,
            d1,
            &state,
            &mut connections,
            &events,
            &mut next_conn_id,
            8,
            Duration::from_secs(5),
            Duration::from_secs(5),
            2,
        )
        .await;
        assert!(errs1.is_empty() && ready1.is_empty());
        while let Some(ev) = event_rx.recv().await {
            if let responses_websocket::WsProviderEvent::Frame {
                connection_id,
                bytes,
                ..
            } = ev
            {
                let _ = gateway.provider_message(connection_id, &bytes).await.unwrap();
                if bytes.windows(18).any(|w| w == b"response.completed") {
                    break;
                }
            }
        }
        assert_eq!(creates2.load(Ordering::SeqCst), 1);

        up1.enabled = true;
        up3.enabled = true;
        replace_websocket_upstreams(&state, vec![up1.clone(), up2.clone(), up3.clone()]);

        let d2 = gateway
            .client_message(
                auth,
                Bytes::from_static(
                    br#"{"type":"response.create","model":"gpt-6.2-sol","store":false,"input":[]}"#,
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d2.candidates.len(), 3);

        let state_clone = state.clone();
        let coordinator = tokio::spawn(async move {
            accepted_b.notified().await;
            let mut disabled_up2 = up2;
            disabled_up2.enabled = false;
            replace_websocket_upstreams(&state_clone, vec![up1, disabled_up2, up3]);
            release_b.notify_one();
        });

        let (_ready2, errs2) = responses_websocket::dispatch_responses_websocket_with_limits(
            &mut gateway,
            d2,
            &state,
            &mut connections,
            &events,
            &mut next_conn_id,
            8,
            Duration::from_secs(5),
            Duration::from_secs(5),
            2,
        )
        .await;
        coordinator.await.unwrap();
        assert!(
            errs2.is_empty(),
            "fallback must skip ineligible reused api-key-2 socket and connect to api-key-3: {errs2:?}"
        );
        assert_eq!(reqs1.load(Ordering::SeqCst), 1);
        assert_eq!(
            creates2.load(Ordering::SeqCst),
            1,
            "reused api-key-2 socket must not receive Turn 2 after becoming ineligible"
        );
        assert_eq!(
            reqs3.load(Ordering::SeqCst),
            1,
            "healthy api-key-3 must serve Turn 2 after skipping reused api-key-2 socket"
        );

        task1.abort();
        task2.abort();
        task3.abort();
    }
}

#[tokio::test]
async fn websocket_dispatch_deadline_bounds_bulkhead_wait_and_connection_prepare() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut up = websocket_upstream(1, "stalled", Url::parse(&format!("http://{addr}/")).unwrap());
    up.kind = UpstreamKind::OpenaiApiKey;

    let mut state = websocket_test_state(
        vec![up],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(WebSocketTestSignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    state.websocket_bulkhead_config = BulkheadRuntimeConfig {
        max_conns_per_upstream: 1,
        semaphore_permits: 1,
        acquire_timeout: Duration::from_secs(30),
    };

    // Hold the sole bulkhead permit so the next acquire stalls for up to 30s unless bounded by deadline.
    let held_guard = state
        .websocket_bulkheads
        .semaphore_only_bulkhead(
            responses_websocket::websocket_breaker_key(Uuid::from_u128(1)),
            state.websocket_bulkhead_config,
        )
        .acquire_owned()
        .await
        .expect("sole bulkhead permit acquired");

    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", HeaderValue::from_str(TEST_KEY.plaintext.as_str()).unwrap());
    let auth = state.lifecycle.authenticate(&headers).await.unwrap();
    let mut gateway = cc_lb_engine::responses_websocket::ResponsesWebSocketGateway::new(
        state.lifecycle.clone(),
        &auth,
        headers,
        state.body_caps.messages,
        8,
    );
    let dispatch = gateway
        .client_message(auth, Bytes::from_static(RESPONSE_CREATE.as_bytes()))
        .await
        .unwrap()
        .unwrap();

    let (events, _event_rx) = tokio::sync::mpsc::channel(8);
    let mut connections = HashMap::new();
    let mut next_conn_id = 1;
    let started = std::time::Instant::now();
    let (_ready, errors) = responses_websocket::dispatch_responses_websocket_with_limits(
        &mut gateway,
        dispatch,
        &state,
        &mut connections,
        &events,
        &mut next_conn_id,
        8,
        Duration::from_millis(80),
        Duration::from_millis(120),
        3,
    )
    .await;
    let elapsed = started.elapsed();
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].status, 504);
    assert_eq!(errors[0].code, "upstream_unavailable");
    assert!(
        elapsed < Duration::from_secs(2),
        "bulkhead wait must be bounded by connect deadline, took {elapsed:?}"
    );
    drop(held_guard);
}

#[test]
fn realtime_websocket_preserves_30s_connect_timeout() {
    assert_eq!(
        responses_websocket::DEFAULT_WS_PROVIDER_CONNECT_TIMEOUT,
        Duration::from_secs(30)
    );
    assert_eq!(
        responses_websocket::WS_PROVIDER_CONNECT_TIMEOUT,
        Duration::from_secs(15)
    );
}

#[tokio::test]
async fn websocket_handshake_public_skips_open_breaker_on_first_api_key_and_reaches_second_behind_16_oauth()
 {
    let mut failing_tasks = Vec::new();
    let mut records = Vec::new();
    let quota_cache = Arc::new(crate::subscription_quota_cache::SubscriptionQuotaCache::new());

    for idx in 1..=16_u128 {
        let (url, _reqs, task) = spawn_http_error_provider(
            429,
            r#"{"error":{"code":"rate_limit_exceeded","message":"rate limited"}}"#.to_owned(),
        )
        .await;
        let mut up = websocket_upstream(idx, &format!("oauth-{idx}"), url);
        up.kind = UpstreamKind::OpenaiOauth;
        seed_subscription_quota(&quota_cache, up.id, 0.01 * idx as f64, 0.01, false);
        failing_tasks.push(task);
        records.push(up);
    }
    let (api1_url, api1_reqs, api1_task) = spawn_http_error_provider(
        500,
        r#"{"error":{"code":"server_error","message":"api1 down"}}"#.to_owned(),
    )
    .await;
    let api1 = websocket_upstream(101, "openai-api-key-1", api1_url);
    records.push(api1.clone());
    let (api2_url, api2_reqs, api2_task) = spawn_responses_success_provider().await;
    let api2 = websocket_upstream(102, "openai-api-key-2", api2_url);
    records.push(api2);

    let state = subscription_websocket_state(records, quota_cache).await;
    // Open breakers on the first 14 OAuth upstreams (so 15 & 16 fail 429) AND on the first API key.
    for id in (1..=14_u128).chain(std::iter::once(101_u128)) {
        for _ in 0..state.breaker_config.failures_to_open {
            state.lifecycle.record_upstream_overload(
                Uuid::from_u128(id),
                None,
                cc_lb_engine::HealthDegradationReason::WsHandshakeError,
            );
        }
    }

    let router = proxy_router(state, 30);
    let (proxy_address, proxy_task) = spawn_proxy_router(router).await;
    let mut req = websocket_request(proxy_address);
    *req.uri_mut() = format!("ws://{proxy_address}/openai/v1/responses")
        .parse()
        .expect("public WS URI parses");
    let (mut client, _) = connect_async(req).await.expect("public WS connects");
    client
        .send(UpstreamMessage::Text(
            r#"{"type":"response.create","model":"gpt-6.2-sol","store":false,"input":[]}"#.into(),
        ))
        .await
        .expect("create sends");
    let message = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .expect("second API key fallback responds")
        .expect("stream stays open")
        .expect("response decodes");
    let created: Value =
        serde_json::from_str(message.to_text().expect("text frame")).expect("json");
    assert_eq!(created["response"]["id"], "healthy");
    assert_eq!(api1_reqs.load(Ordering::SeqCst), 0);
    assert_eq!(api2_reqs.load(Ordering::SeqCst), 1);

    let _ = client.close(None).await;
    proxy_task.abort();
    api1_task.abort();
    api2_task.abort();
    for task in failing_tasks {
        task.abort();
    }
}

#[tokio::test]
#[allow(clippy::result_large_err)]
async fn websocket_handshake_post_upgrade_quota_exhaustion_skips_pin_and_continues_and_respects_deadline()
 {
    // Part A: Exhausting an OAuth candidate DURING its WebSocket upgrade drops the uncommitted
    // socket, avoids pinning `session_upstream`/`session_oauth`, and fails over cleanly.
    {
        let quota_cache = Arc::new(crate::subscription_quota_cache::SubscriptionQuotaCache::new());
        let up1_id = Uuid::from_u128(1);
        let upgrade_count_1 = Arc::new(AtomicUsize::new(0));
        let text_msgs_1 = Arc::new(AtomicUsize::new(0));

        let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr1 = listener1.local_addr().unwrap();
        let quota_for_up1 = quota_cache.clone();
        let upgrade_1_task = upgrade_count_1.clone();
        let text_1_task = text_msgs_1.clone();
        let task1 = tokio::spawn(async move {
            while let Ok((socket, _)) = listener1.accept().await {
                upgrade_1_task.fetch_add(1, Ordering::SeqCst);
                let quota = quota_for_up1.clone();
                let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(
                    socket,
                    |_req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                     resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                        seed_subscription_quota(&quota, up1_id, 0.0, 1.0, true);
                        Ok(resp)
                    },
                )
                .await
                else {
                    continue;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    if msg.is_text() {
                        text_1_task.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }
        });

        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let reqs2 = Arc::new(AtomicUsize::new(0));
        let reqs2_task = reqs2.clone();
        let task2 = tokio::spawn(async move {
            let (socket, _) = listener2.accept().await.unwrap();
            let mut ws = accept_async(socket).await.unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                if msg.is_text() {
                    let count = reqs2_task.fetch_add(1, Ordering::SeqCst) + 1;
                    ws.send(UpstreamMessage::Text(
                        format!(
                            r#"{{"type":"response.created","response":{{"id":"healthy-{count}","store":false}}}}"#
                        )
                        .into(),
                    ))
                    .await
                    .unwrap();
                    ws.send(UpstreamMessage::Text(
                        format!(
                            r#"{{"type":"response.completed","response":{{"id":"healthy-{count}","status":"completed","usage":{{"input_tokens":1,"output_tokens":1}}}}}}"#
                        )
                        .into(),
                    ))
                    .await
                    .unwrap();
                }
            }
        });

        let mut up1 =
            websocket_upstream(1, "oauth-1", Url::parse(&format!("http://{addr1}/")).unwrap());
        up1.kind = UpstreamKind::OpenaiOauth;
        let mut up2 =
            websocket_upstream(2, "oauth-2", Url::parse(&format!("http://{addr2}/")).unwrap());
        up2.kind = UpstreamKind::OpenaiOauth;
        seed_subscription_quota(&quota_cache, up1.id, 0.05, 0.05, false);
        seed_subscription_quota(&quota_cache, up2.id, 0.20, 0.20, false);

        let state = subscription_websocket_state(vec![up1, up2], quota_cache).await;
        let headers = {
            let mut h = HeaderMap::new();
            h.insert("x-api-key", HeaderValue::from_str(TEST_KEY.plaintext.as_str()).unwrap());
            h
        };
        let auth = state.lifecycle.authenticate(&headers).await.unwrap();
        let mut gateway = cc_lb_engine::responses_websocket::ResponsesWebSocketGateway::new(
            state.lifecycle.clone(),
            &auth,
            headers,
            state.body_caps.messages,
            8,
        )
        .with_codex_backend(true);

        let d1 = gateway
            .client_message(
                auth.clone(),
                Bytes::from_static(
                    br#"{"type":"response.create","model":"gpt-6.2-sol","store":false,"input":[]}"#,
                ),
            )
            .await
            .unwrap()
            .unwrap();
        let (events, mut event_rx) = tokio::sync::mpsc::channel(16);
        let mut connections = HashMap::new();
        let mut next_conn_id = 1;
        let (_ready1, errs1) = responses_websocket::dispatch_responses_websocket_with_limits(
            &mut gateway,
            d1,
            &state,
            &mut connections,
            &events,
            &mut next_conn_id,
            8,
            Duration::from_secs(5),
            Duration::from_secs(5),
            3,
        )
        .await;
        assert!(errs1.is_empty());
        assert_eq!(upgrade_count_1.load(Ordering::SeqCst), 1);
        assert_eq!(
            text_msgs_1.load(Ordering::SeqCst),
            0,
            "post-upgrade exhausted oauth-1 must be dropped before any response.create write"
        );
        assert_eq!(
            connections.len(),
            1,
            "only committed oauth-2 socket must remain registered"
        );
        while let Some(ev) = event_rx.recv().await {
            if let responses_websocket::WsProviderEvent::Frame {
                connection_id,
                bytes,
                ..
            } = ev
            {
                let _ = gateway.provider_message(connection_id, &bytes).await.unwrap();
                if bytes.windows(18).any(|w| w == b"response.completed") {
                    break;
                }
            }
        }
        assert_eq!(reqs2.load(Ordering::SeqCst), 1);

        // Turn 2 must route directly via healthy oauth-2 (never pinned to rejected oauth-1).
        let d2 = gateway
            .client_message(
                auth,
                Bytes::from_static(
                    br#"{"type":"response.create","model":"gpt-6.2-sol","store":false,"input":[]}"#,
                ),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(d2.candidates.len(), 1);
        assert_eq!(d2.candidates[0].upstream_name, "oauth-2");
        let (_ready2, errs2) = responses_websocket::dispatch_responses_websocket_with_limits(
            &mut gateway,
            d2,
            &state,
            &mut connections,
            &events,
            &mut next_conn_id,
            8,
            Duration::from_secs(5),
            Duration::from_secs(5),
            3,
        )
        .await;
        assert!(errs2.is_empty());
        while let Some(ev) = event_rx.recv().await {
            if let responses_websocket::WsProviderEvent::Frame {
                connection_id,
                bytes,
                ..
            } = ev
            {
                let _ = gateway.provider_message(connection_id, &bytes).await.unwrap();
                if bytes.windows(18).any(|w| w == b"response.completed") {
                    break;
                }
            }
        }
        assert_eq!(upgrade_count_1.load(Ordering::SeqCst), 1);
        assert_eq!(reqs2.load(Ordering::SeqCst), 2);

        task1.abort();
        task2.abort();
    }

    // Part B: Post-upgrade `validate_candidate_for_send` stalling past deadline cleans up the
    // uncommitted socket and returns 504 without writing to the upstream.
    {
        use std::sync::atomic::AtomicBool;
        struct ArmableStallKeyStore {
            armed: Arc<AtomicBool>,
            release: Arc<tokio::sync::Notify>,
        }

        #[async_trait]
        impl ManagedKeyStore for ArmableStallKeyStore {
            async fn issue(
                &self,
                principal_id: &str,
                key_id: &str,
                params: IssueParams,
            ) -> StorageResult<StoredApiKeyRecord> {
                FixtureKeyStore.issue(principal_id, key_id, params).await
            }

            async fn get(
                &self,
                principal_id: &str,
                key_id: &str,
            ) -> StorageResult<Option<StoredApiKeyRecord>> {
                FixtureKeyStore.get(principal_id, key_id).await
            }

            async fn lookup_by_index_hash(
                &self,
                index_hash: &[u8; 32],
            ) -> StorageResult<Option<(String, String, StoredApiKeyRecord)>> {
                if self.armed.load(Ordering::SeqCst) {
                    self.release.notified().await;
                }
                FixtureKeyStore.lookup_by_index_hash(index_hash).await
            }

            async fn list_by_principal(
                &self,
                principal_id: &str,
            ) -> StorageResult<Vec<StoredApiKeyRecord>> {
                FixtureKeyStore.list_by_principal(principal_id).await
            }

            async fn list_all(&self) -> StorageResult<Vec<(String, String, StoredApiKeyRecord)>> {
                FixtureKeyStore.list_all().await
            }

            async fn update(
                &self,
                principal_id: &str,
                key_id: &str,
                mutation: ApiKeyMutation,
            ) -> StorageResult<()> {
                FixtureKeyStore.update(principal_id, key_id, mutation).await
            }

            async fn revoke_zero_secrets(&self, principal_id: &str, key_id: &str) -> StorageResult<()> {
                FixtureKeyStore.revoke_zero_secrets(principal_id, key_id).await
            }
        }

        let armed = Arc::new(AtomicBool::new(false));
        let release = Arc::new(tokio::sync::Notify::new());
        let text_msgs = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let armed_task = armed.clone();
        let text_task = text_msgs.clone();
        let server_task = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(
                socket,
                |_req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                 resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                    // Stall the very next `authenticate()` inside post-upgrade validation.
                    armed_task.store(true, Ordering::SeqCst);
                    Ok(resp)
                },
            )
            .await
            else {
                return;
            };
            while let Some(Ok(msg)) = ws.next().await {
                if msg.is_text() {
                    text_task.fetch_add(1, Ordering::SeqCst);
                }
            }
        });

        let up = websocket_upstream(1, "slow-validate", Url::parse(&format!("http://{addr}/")).unwrap());
        let state = websocket_test_state(
            vec![up],
            TerminalStrategy::FirstPick,
            DrainController::new(),
            Arc::new(WebSocketTestSignerFactory),
            Arc::new(ArmableStallKeyStore {
                armed,
                release: release.clone(),
            }),
            vec!["*".to_owned()],
        )
        .await;
        let mut headers = HeaderMap::new();
        headers.insert("x-api-key", HeaderValue::from_str(TEST_KEY.plaintext.as_str()).unwrap());
        let auth = state.lifecycle.authenticate(&headers).await.unwrap();
        let mut gateway = cc_lb_engine::responses_websocket::ResponsesWebSocketGateway::new(
            state.lifecycle.clone(),
            &auth,
            headers,
            state.body_caps.messages,
            8,
        );
        let dispatch = gateway
            .client_message(auth, Bytes::from_static(RESPONSE_CREATE.as_bytes()))
            .await
            .unwrap()
            .unwrap();
        let (events, _event_rx) = tokio::sync::mpsc::channel(8);
        let mut connections = HashMap::new();
        let mut next_conn_id = 1;
        let (_ready, errors) = responses_websocket::dispatch_responses_websocket_with_limits(
            &mut gateway,
            dispatch,
            &state,
            &mut connections,
            &events,
            &mut next_conn_id,
            8,
            Duration::from_millis(80),
            Duration::from_millis(120),
            1,
        )
        .await;
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].status, 504);
        assert_eq!(errors[0].code, "upstream_unavailable");
        assert!(connections.is_empty(), "timed-out uncommitted socket must be dropped");
        assert_eq!(text_msgs.load(Ordering::SeqCst), 0);

        release.notify_waiters();
        server_task.abort();
    }
}

#[tokio::test]
async fn websocket_relay_delivers_buffered_response_failed_before_pending_expiry() {
    use futures_util::StreamExt as _;

    // Obtain a real axum WebSocket `SplitSink` by upgrading a loopback socket.
    let (sink_tx, sink_rx) = tokio::sync::oneshot::channel();
    let sink_tx = Arc::new(std::sync::Mutex::new(Some(sink_tx)));
    let app = axum::Router::new().route(
        "/ws",
        axum::routing::get(move |ws: axum::extract::ws::WebSocketUpgrade| {
            let sink_tx = sink_tx.clone();
            async move {
                ws.on_upgrade(move |socket| async move {
                    let (sink, _stream) = socket.split();
                    if let Some(tx) = sink_tx.lock().unwrap().take() {
                        let _ = tx.send(sink);
                    }
                    std::future::pending::<()>().await;
                })
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut client_ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    let mut downstream_sink = sink_rx.await.unwrap();

    // Stand up a real proxy gateway turn using `websocket_test_state` + open provider socket
    // that keeps its WebSocket open after `response.created` so no premature `Closed` event
    // arrives ahead of our synthetic `response.failed`.
    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let up_url = Url::parse(&format!("http://{up_addr}/")).unwrap();
    let up_task = tokio::spawn(async move {
        let Ok((socket, _)) = up_listener.accept().await else {
            return;
        };
        let Ok(mut provider) = accept_async(socket).await else {
            return;
        };
        while let Some(Ok(message)) = provider.next().await {
            if message.is_text() {
                let _ = provider
                    .send(UpstreamMessage::Text(
                        r#"{"type":"response.created","response":{"id":"healthy","store":false}}"#
                            .into(),
                    ))
                    .await;
                break;
            }
        }
        while let Some(Ok(_)) = provider.next().await {}
    });
    let up = websocket_upstream(1, "provider-a", up_url);
    let relay_state = websocket_test_state(
        vec![up.clone()],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(WebSocketTestSignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let mut r_headers = HeaderMap::new();
    r_headers.insert("x-api-key", HeaderValue::from_str(TEST_KEY.plaintext.as_str()).unwrap());
    let r_auth = relay_state.lifecycle.authenticate(&r_headers).await.unwrap();
    let mut r_gateway = cc_lb_engine::responses_websocket::ResponsesWebSocketGateway::new(
        relay_state.lifecycle.clone(),
        &r_auth,
        r_headers,
        relay_state.body_caps.messages,
        8,
    );
    let d1 = r_gateway
        .client_message(
            r_auth,
            Bytes::from_static(
                br#"{"type":"response.create","model":"gpt-test","store":false,"input":[]}"#,
            ),
        )
        .await
        .unwrap()
        .unwrap();
    let (events, mut event_rx) = tokio::sync::mpsc::channel(16);
    let mut connections = HashMap::new();
    let mut next_conn_id = 1;
    let (_ready, errs) = responses_websocket::dispatch_responses_websocket_with_limits(
        &mut r_gateway,
        d1,
        &relay_state,
        &mut connections,
        &events,
        &mut next_conn_id,
        8,
        Duration::from_secs(5),
        Duration::from_secs(5),
        1,
    )
    .await;
    assert!(errs.is_empty());
    // Consume the mock provider's initial `response.created` (`healthy`), park on a statusless
    // `error` (`healthy`), buffer a timely `response.failed` behind a slow dispatch past the
    // deadline, and prove `drain_buffered_ws_events_before_expiry` forwards `response.failed`
    // rather than synthesizing an expiry terminal.
    let conn_id = *connections.keys().next().unwrap();
    let first_created = loop {
        match event_rx.recv().await.unwrap() {
            responses_websocket::WsProviderEvent::Frame { bytes, .. } => break bytes,
            _ => continue,
        }
    };
    assert!(r_gateway.provider_message(conn_id, &first_created).await.unwrap().forward);
    let statusless_err = Bytes::from_static(
        br#"{"type":"error","response_id":"healthy","error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
    );
    assert!(r_gateway.provider_message(conn_id, &statusless_err).await.unwrap().forward);
    let past_deadline = r_gateway
        .next_pending_error_deadline()
        .expect("pending terminal scheduled")
        + Duration::from_secs(1);

    events
        .send(responses_websocket::WsProviderEvent::Frame {
            connection_id: conn_id,
            bytes: Bytes::from_static(
                br#"{"type":"response.failed","response":{"id":"healthy","status":"failed","error":{"code":"server_is_overloaded","message":"Overloaded"}}}"#,
            ),
            text: true,
        })
        .await
        .unwrap();

    let mut dispatches = VecDeque::new();
    assert!(
        responses_websocket::drain_buffered_ws_events_before_expiry(
            &mut event_rx,
            &mut r_gateway,
            &mut connections,
            &mut dispatches,
            &mut downstream_sink,
            past_deadline,
        )
        .await
    );
    assert!(
        r_gateway.next_pending_error_deadline().is_none(),
        "buffered response.failed must drain and retire the pending terminal"
    );
    let forwarded = tokio::time::timeout(Duration::from_secs(5), client_ws.next())
        .await
        .expect("forwarded frame arrives")
        .unwrap()
        .unwrap();
    let forwarded_json: Value = serde_json::from_str(forwarded.to_text().unwrap()).unwrap();
    assert_eq!(forwarded_json["type"], "response.failed");

    let _ = client_ws.close(None).await;
    server_task.abort();
    up_task.abort();
}

#[tokio::test]
async fn websocket_relay_expiry_drains_full_channel_snapshot_past_drain_batch() {
    use futures_util::StreamExt as _;

    // Obtain a real axum WebSocket `SplitSink` by upgrading a loopback socket.
    let (sink_tx, sink_rx) = tokio::sync::oneshot::channel();
    let sink_tx = Arc::new(std::sync::Mutex::new(Some(sink_tx)));
    let app = axum::Router::new().route(
        "/ws",
        axum::routing::get(move |ws: axum::extract::ws::WebSocketUpgrade| {
            let sink_tx = sink_tx.clone();
            async move {
                ws.on_upgrade(move |socket| async move {
                    let (sink, _stream) = socket.split();
                    if let Some(tx) = sink_tx.lock().unwrap().take() {
                        let _ = tx.send(sink);
                    }
                    std::future::pending::<()>().await;
                })
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (mut client_ws, _) = connect_async(format!("ws://{addr}/ws")).await.unwrap();
    let mut downstream_sink = sink_rx.await.unwrap();

    let up_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let up_addr = up_listener.local_addr().unwrap();
    let up_url = Url::parse(&format!("http://{up_addr}/")).unwrap();
    let up_task = tokio::spawn(async move {
        let Ok((socket, _)) = up_listener.accept().await else {
            return;
        };
        let Ok(mut provider) = accept_async(socket).await else {
            return;
        };
        while let Some(Ok(message)) = provider.next().await {
            if message.is_text() {
                let _ = provider
                    .send(UpstreamMessage::Text(
                        r#"{"type":"response.created","response":{"id":"healthy","store":false}}"#
                            .into(),
                    ))
                    .await;
                break;
            }
        }
        while let Some(Ok(_)) = provider.next().await {}
    });
    let up = websocket_upstream(1, "provider-a", up_url);
    let relay_state = websocket_test_state(
        vec![up.clone()],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(WebSocketTestSignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let mut r_headers = HeaderMap::new();
    r_headers.insert("x-api-key", HeaderValue::from_str(TEST_KEY.plaintext.as_str()).unwrap());
    let r_auth = relay_state.lifecycle.authenticate(&r_headers).await.unwrap();
    let mut r_gateway = cc_lb_engine::responses_websocket::ResponsesWebSocketGateway::new(
        relay_state.lifecycle.clone(),
        &r_auth,
        r_headers,
        relay_state.body_caps.messages,
        8,
    );
    let d1 = r_gateway
        .client_message(
            r_auth,
            Bytes::from_static(
                br#"{"type":"response.create","model":"gpt-test","store":false,"input":[]}"#,
            ),
        )
        .await
        .unwrap()
        .unwrap();
    // Default provider event queue holds 100 events (> MAX_WS_EVENT_DRAIN_BATCH = 64).
    let (events, mut event_rx) = tokio::sync::mpsc::channel(100);
    let mut connections = HashMap::new();
    let mut next_conn_id = 1;
    let (_ready, errs) = responses_websocket::dispatch_responses_websocket_with_limits(
        &mut r_gateway,
        d1,
        &relay_state,
        &mut connections,
        &events,
        &mut next_conn_id,
        8,
        Duration::from_secs(5),
        Duration::from_secs(5),
        1,
    )
    .await;
    assert!(errs.is_empty());

    let conn_id = *connections.keys().next().unwrap();
    let first_created = loop {
        match event_rx.recv().await.unwrap() {
            responses_websocket::WsProviderEvent::Frame { bytes, .. } => break bytes,
            _ => continue,
        }
    };
    assert!(r_gateway.provider_message(conn_id, &first_created).await.unwrap().forward);
    let statusless_err = Bytes::from_static(
        br#"{"type":"error","response_id":"healthy","error":{"type":"service_unavailable_error","code":"server_is_overloaded","message":"Overloaded"}}"#,
    );
    assert!(r_gateway.provider_message(conn_id, &statusless_err).await.unwrap().forward);
    let past_deadline = r_gateway
        .next_pending_error_deadline()
        .expect("pending terminal scheduled")
        + Duration::from_secs(1);

    // Enqueue 70 benign frames followed by a genuine `response.failed` at position 71,
    // beyond the 64-event ordinary drain batch.
    for _ in 0..70 {
        events
            .send(responses_websocket::WsProviderEvent::Frame {
                connection_id: conn_id,
                bytes: Bytes::from_static(
                    br#"{"type":"responsesapi.websocket_timing","timing":{"stage":"ttft","duration_ms":1}}"#,
                ),
                text: true,
            })
            .await
            .unwrap();
    }
    events
        .send(responses_websocket::WsProviderEvent::Frame {
            connection_id: conn_id,
            bytes: Bytes::from_static(
                br#"{"type":"response.failed","response":{"id":"healthy","status":"failed","error":{"code":"server_is_overloaded","message":"Overloaded"},"usage":{"input_tokens":12,"output_tokens":3,"total_tokens":15}}}"#,
            ),
            text: true,
        })
        .await
        .unwrap();

    let mut dispatches = VecDeque::new();
    assert!(
        responses_websocket::drain_buffered_ws_events_before_expiry(
            &mut event_rx,
            &mut r_gateway,
            &mut connections,
            &mut dispatches,
            &mut downstream_sink,
            past_deadline,
        )
        .await
    );
    assert!(
        r_gateway.next_pending_error_deadline().is_none(),
        "full channel snapshot drain must deliver response.failed past position 64"
    );

    let mut seen_timing = 0_usize;
    let mut seen_failed = false;
    for _ in 0..71 {
        let frame = tokio::time::timeout(Duration::from_secs(5), client_ws.next())
            .await
            .expect("buffered frame arrives")
            .unwrap()
            .unwrap();
        let json: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        match json["type"].as_str() {
            Some("responsesapi.websocket_timing") => seen_timing += 1,
            Some("response.failed") => {
                assert_eq!(json["response"]["usage"]["input_tokens"], 12);
                seen_failed = true;
            }
            other => panic!("unexpected frame {other:?}: {json}"),
        }
    }
    assert_eq!(seen_timing, 70);
    assert!(seen_failed);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), client_ws.next())
            .await
            .is_err(),
        "expiry must not synthesize a duplicate error after delivering genuine response.failed"
    );

    let _ = client_ws.close(None).await;
    server_task.abort();
    up_task.abort();
}

#[tokio::test]
async fn websocket_relay_bounded_drain_delivers_client_interrupt_under_continuous_provider_stream() {
    use futures_util::{SinkExt as _, StreamExt as _};

    let interrupt_seen = Arc::new(tokio::sync::Notify::new());
    let interrupt_seen_task = interrupt_seen.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let provider_addr = listener.local_addr().unwrap();
    let provider_url = Url::parse(&format!("http://{provider_addr}/")).unwrap();

    let provider_task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (mut provider_sink, mut provider_stream) = accept_async(socket).await.unwrap().split();
        while let Some(Ok(message)) = provider_stream.next().await {
            if message.is_text() {
                provider_sink
                    .send(UpstreamMessage::Text(
                        r#"{"type":"response.created","response":{"id":"r_stream","status":"in_progress","store":false}}"#
                            .into(),
                    ))
                    .await
                    .unwrap();
                break;
            }
        }
        // Continuously emit deltas so the relay's provider queue stays replenished while waiting
        // for `response.interrupt`.
        let mut seq = 0_u64;
        loop {
            let incoming = tokio::select! {
                biased;
                msg = provider_stream.next() => Some(msg),
                send_res = async {
                    seq = seq.saturating_add(1);
                    let delta = format!(
                        r#"{{"type":"response.output_text.delta","response_id":"r_stream","item_id":"item_1","output_index":0,"content_index":0,"sequence_number":{seq},"delta":"x"}}"#
                    );
                    provider_sink.send(UpstreamMessage::Text(delta.into())).await
                } => {
                    if send_res.is_err() {
                        break;
                    }
                    None
                }
            };
            if let Some(msg) = incoming {
                match msg {
                    Some(Ok(UpstreamMessage::Text(text)))
                        if text.contains("\"response.interrupt\"") =>
                    {
                        interrupt_seen_task.notify_one();
                        let _ = provider_sink
                            .send(UpstreamMessage::Text(
                                r#"{"type":"response.incomplete","response":{"id":"r_stream","status":"incomplete","incomplete_details":{"reason":"interrupted"}}}"#
                                    .into(),
                            ))
                            .await;
                        break;
                    }
                    Some(Ok(UpstreamMessage::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
        }
    });

    let router = websocket_test_router(
        vec![websocket_upstream(1, "openai", provider_url)],
        TerminalStrategy::FirstPick,
    )
    .await;
    let (proxy_address, proxy_task) = spawn_proxy_router(router).await;
    let (mut client, _) = connect_async(websocket_request(proxy_address))
        .await
        .expect("downstream handshake succeeds");

    client
        .send(UpstreamMessage::Text(RESPONSE_CREATE.into()))
        .await
        .unwrap();

    // Wait for `response.created`, then immediately send `response.interrupt` while continuing
    // to read deltas so backpressure never blocks the socket.
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .expect("created frame arrives")
            .unwrap()
            .unwrap();
        if let UpstreamMessage::Text(text) = msg
            && text.contains("\"response.created\"")
        {
            break;
        }
    }

    client
        .send(UpstreamMessage::Text(
            r#"{"type":"response.interrupt","response_id":"r_stream"}"#.into(),
        ))
        .await
        .unwrap();

    let notified = interrupt_seen.notified();
    tokio::pin!(notified);
    let mut saw_interrupt = false;
    let mut got_incomplete = false;
    while !(saw_interrupt && got_incomplete) {
        tokio::select! {
            biased;
            _ = &mut notified, if !saw_interrupt => {
                saw_interrupt = true;
            }
            msg = tokio::time::timeout(Duration::from_secs(5), client.next()) => {
                let msg = msg.expect("downstream read does not stall").unwrap().unwrap();
                if let UpstreamMessage::Text(text) = msg
                    && text.contains("\"response.incomplete\"")
                {
                    got_incomplete = true;
                }
            }
        }
    }
    assert!(saw_interrupt && got_incomplete, "interrupt and incomplete terminal must both arrive");
    let _ = client.close(None).await;
    proxy_task.abort();
    provider_task.abort();
}

async fn spawn_responses_multi_turn_provider() -> (Url, Arc<AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("provider listener binds");
    let address = listener
        .local_addr()
        .expect("provider listener has an address");
    let turns = Arc::new(AtomicUsize::new(0));
    let turns_task = turns.clone();
    let task = tokio::spawn(async move {
        let mut idx = 0_usize;
        loop {
            let Ok((socket, _)) = listener.accept().await else {
                break;
            };
            let Ok(mut provider) = accept_async(socket).await else {
                continue;
            };
            let turns_conn = turns_task.clone();
            tokio::spawn(async move {
                while let Some(Ok(message)) = provider.next().await {
                    if message.is_text() {
                        idx += 1;
                        turns_conn.fetch_add(1, Ordering::SeqCst);
                        let resp_id = format!("healthy_t{idx}");
                        let created = serde_json::json!({
                            "type": "response.created",
                            "response": {"id": resp_id, "status": "in_progress", "store": false}
                        })
                        .to_string();
                        let completed = serde_json::json!({
                            "type": "response.completed",
                            "response": {
                                "id": resp_id,
                                "status": "completed",
                                "store": false,
                                "output": [],
                                "usage": {"input_tokens": 2, "output_tokens": 0}
                            }
                        })
                        .to_string();
                        if provider
                            .send(UpstreamMessage::Text(created.into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        if provider
                            .send(UpstreamMessage::Text(completed.into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            });
        }
    });
    (
        Url::parse(&format!("http://{address}/")).expect("provider URL parses"),
        turns,
        task,
    )
}

#[tokio::test]
async fn websocket_prewarm_does_not_claim_probe_on_probe_ready_upstream() {
    use cc_lb_clock::Clock as _;
    use cc_lb_engine::upstream_health::{
        CandidateHealth, HealthDegradationReason, LaneAState, UpstreamAvailability,
        UpstreamHealthConfig,
    };

    let (provider_url, turns, provider_task) = spawn_responses_multi_turn_provider().await;
    let mut up = websocket_upstream(1, "oauth-1", provider_url);
    up.kind = UpstreamKind::OpenaiOauth;
    let up_id = up.id;

    let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(
        cc_lb_clock::unix_secs(std::time::SystemTime::now()),
    ));
    let clock_handle: ClockHandle = clock.clone();
    let sqlite = Arc::new(
        cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock_handle.clone())
            .await
            .expect("in-memory storage opens"),
    );
    let storage: Arc<dyn Storage> = sqlite;
    let builtin_authn = Arc::new(BuiltinAuthn::new(
        Arc::new(KeyStore::new(Arc::new(FixtureKeyStore))),
        clock_handle.clone(),
    ));
    let filter: Arc<dyn cc_lb_routing::FilterPlugin> = Arc::new(
        cc_lb_routing_eval::builtin_filters::subscription_preference::SubscriptionPreferenceFilter::with_clock(
            clock_handle.clone(),
        ),
    );
    let principal_view = Arc::new(PrincipalView::for_tests(
        TEST_PRINCIPAL,
        true,
        vec!["*".to_owned()],
        Vec::new(),
        HashMap::from([(
            TEST_PRINCIPAL.to_owned(),
            (
                Some(Arc::new(RouterPipelineCache {
                    user_filters: vec![filter],
                    terminal: TerminalStrategy::FirstPick,
                    instantiation_error: None,
                    provider_filters: None,
                })),
                DialectCache::Inherit,
            ),
        )]),
    ));
    let quota_cache = Arc::new(crate::subscription_quota_cache::SubscriptionQuotaCache::new());
    seed_subscription_quota(&quota_cache, up_id, 0.05, 0.05, false);
    let dynamic_view = Arc::new(DynamicViewHolder::new(
        cc_lb_control::dynamic_view::DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(WebSocketTestSignerFactory))
            .principal_view(principal_view)
            .subscription_quota_cache(quota_cache)
            .subscription_quota_routing_max_staleness_secs(60)
            .upstream_records(vec![up])
            .build(),
    ));
    let availability = Arc::new(UpstreamAvailability::new(
        UpstreamHealthConfig {
            failures_to_open: 2,
            half_open_after: Duration::from_secs(30),
            ..UpstreamHealthConfig::default()
        },
        clock_handle.clone(),
    ));
    let lifecycle = Arc::new(
        Lifecycle::new_with_dynamic_view(
            builtin_authn,
            dynamic_view.clone(),
            make_default_dispatcher(50),
            LifecycleConfig::default(),
            clock_handle.clone(),
        )
        .with_upstream_availability(availability.clone()),
    );
    let state = ProxyState {
        lifecycle,
        body_caps: RequestBodyCaps {
            messages: 1024 * 1024,
            files: 1024 * 1024,
        },
        server_state: Arc::new(ServerStateHandle::new_starting()),
        start_time: Instant::now(),
        drain_controller: DrainController::new(),
        aead: Arc::new(AeadService::from_master_key([0; 32])),
        storage,
        dynamic_view,
        clock: clock_handle,
        breaker_config: BreakerRuntimeConfig::default(),
        websocket_bulkheads: Arc::new(BulkheadRegistry::new()),
        websocket_bulkhead_config: BulkheadRuntimeConfig {
            max_conns_per_upstream: 50,
            semaphore_permits: 100,
            acquire_timeout: Duration::from_secs(1),
        },
        dns_resolver: cc_lb_engine::MetricDnsResolver::new(
            &cc_lb_engine::dns_cache::DnsResolverConfig::default(),
        )
        .expect("default DNS resolver builds"),
        upstream_connect_timeout: Duration::from_secs(30),
        federation_service: None,
    };

    // Put oauth-1 into ProbeReady.
    availability.record_overload(up_id, None, HealthDegradationReason::Overload);
    availability.record_overload(up_id, None, HealthDegradationReason::Overload);
    clock.advance(Duration::from_secs(35));
    let now_ms = u64::try_from(cc_lb_clock::unix_millis(clock.now())).expect("clock ms");
    assert_eq!(
        availability.classify_candidate(up_id, now_ms),
        CandidateHealth::ProbeReady
    );
    let cusum_before = availability.slot_snapshot(up_id).expect("slot").cusum_milli;

    let router = proxy_router(state, 30);
    let (proxy_address, proxy_task) = spawn_proxy_router(router).await;
    let mut codex_req = websocket_request(proxy_address);
    *codex_req.uri_mut() = format!("ws://{proxy_address}/openai/backend-api/codex/responses")
        .parse()
        .expect("codex WS URI parses");
    let (mut client, _) = connect_async(codex_req).await.expect("codex WS connects");

    // 1. Prewarm turn (`generate: false`) runs on ProbeReady oauth-1 (panic mode) and completes,
    //    but MUST NOT claim ProbeGuard or heal Demoted/CUSUM.
    client
        .send(UpstreamMessage::Text(
            r#"{"type":"response.create","model":"gpt-5.4","generate":false,"store":false,"input":[]}"#
                .into(),
        ))
        .await
        .expect("prewarm sends");
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .expect("prewarm completes")
            .unwrap()
            .unwrap();
        if let UpstreamMessage::Text(text) = msg {
            assert!(
                !text.contains("\"error\""),
                "unexpected error frame during prewarm: {text}"
            );
            if text.contains("\"response.completed\"") {
                break;
            }
        }
    }
    let after_prewarm = availability.slot_snapshot(up_id).expect("slot");
    assert_eq!(after_prewarm.lane_a, LaneAState::Demoted);
    assert!(!after_prewarm.probe_in_flight);
    assert_eq!(after_prewarm.cusum_milli, cusum_before);

    // 2. Control: a fresh socket's real generation turn DOES claim ProbeGuard on connect
    //    and heal oauth-1 to Healthy.
    let mut codex_req2 = websocket_request(proxy_address);
    *codex_req2.uri_mut() = format!("ws://{proxy_address}/openai/backend-api/codex/responses")
        .parse()
        .expect("codex WS URI parses");
    let (mut client2, _) = connect_async(codex_req2).await.expect("second codex WS connects");
    client2
        .send(UpstreamMessage::Text(
            r#"{"type":"response.create","model":"gpt-5.4","store":false,"input":[]}"#.into(),
        ))
        .await
        .expect("real turn sends");
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), client2.next())
            .await
            .expect("real turn completes")
            .unwrap()
            .unwrap();
        if let UpstreamMessage::Text(text) = msg {
            assert!(
                !text.contains("\"error\""),
                "unexpected error frame during real generation turn: {text}"
            );
            if text.contains("\"response.completed\"") {
                break;
            }
        }
    }
    assert_eq!(
        availability.slot_snapshot(up_id).expect("slot").lane_a,
        LaneAState::Healthy
    );
    assert_eq!(turns.load(Ordering::SeqCst), 2);

    let _ = client2.close(None).await;
    let _ = client.close(None).await;
    proxy_task.abort();
    provider_task.abort();
}

#[tokio::test]
async fn websocket_connect_dial_503_excludes_upstream_for_session_and_falls_back() {
    use cc_lb_engine::upstream_health::LaneAState;

    let (fail_url, fail_reqs, fail_task) = spawn_http_error_provider(
        503,
        r#"{"error":{"code":"server_is_overloaded","message":"The server is currently overloaded"}}"#
            .to_owned(),
    )
    .await;
    let (ok_url, ok_turns, ok_task) = spawn_responses_multi_turn_provider().await;

    let mut up1 = websocket_upstream(1, "oauth-bear-503", fail_url);
    up1.kind = UpstreamKind::OpenaiOauth;
    let up1_id = up1.id;
    let mut up2 = websocket_upstream(2, "oauth-isac-ok", ok_url);
    up2.kind = UpstreamKind::OpenaiOauth;
    let up2_id = up2.id;

    let quota_cache = Arc::new(crate::subscription_quota_cache::SubscriptionQuotaCache::new());
    seed_subscription_quota(&quota_cache, up1_id, 0.05, 0.05, false);
    seed_subscription_quota(&quota_cache, up2_id, 0.20, 0.20, false);

    let state = subscription_websocket_state(vec![up1, up2], quota_cache).await;
    let lifecycle = state.lifecycle.clone();
    let router = proxy_router(state, 30);
    let (proxy_address, proxy_task) = spawn_proxy_router(router).await;
    let mut codex_req = websocket_request(proxy_address);
    *codex_req.uri_mut() = format!("ws://{proxy_address}/openai/backend-api/codex/responses")
        .parse()
        .expect("codex WS URI parses");
    let (mut client, _) = connect_async(codex_req).await.expect("codex WS connects");

    // Turn 1: oauth-bear-503 rejects handshake with 503 -> falls back to oauth-isac-ok.
    // oauth-bear-503 stays globally Healthy (1 < failures_to_open=3), but is added to session_overloaded_upstreams.
    client
        .send(UpstreamMessage::Text(
            r#"{"type":"response.create","model":"gpt-5.4","store":false,"input":[]}"#.into(),
        ))
        .await
        .expect("turn 1 sends");
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .expect("turn 1 completes on fallback")
            .unwrap()
            .unwrap();
        if let UpstreamMessage::Text(text) = msg {
            assert!(
                !text.contains("\"error\""),
                "unexpected error frame during turn 1: {text}"
            );
            if text.contains("\"response.completed\"") {
                break;
            }
        }
    }
    assert_eq!(fail_reqs.load(Ordering::SeqCst), 1);
    assert_eq!(ok_turns.load(Ordering::SeqCst), 1);
    assert_eq!(
        lifecycle
            .upstream_availability()
            .slot_snapshot(up1_id)
            .expect("slot")
            .lane_a,
        LaneAState::Healthy
    );

    // Turn 2 on the same WS session: must NOT hit oauth-bear-503 again despite lower utilization (0.05 < 0.20)
    // and global Healthy state; goes straight to oauth-isac-ok.
    client
        .send(UpstreamMessage::Text(
            r#"{"type":"response.create","model":"gpt-5.4","store":false,"input":[]}"#.into(),
        ))
        .await
        .expect("turn 2 sends");
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .expect("turn 2 completes")
            .unwrap()
            .unwrap();
        if let UpstreamMessage::Text(text) = msg {
            assert!(
                !text.contains("\"error\""),
                "unexpected error frame during turn 2: {text}"
            );
            if text.contains("\"response.completed\"") {
                break;
            }
        }
    }
    assert_eq!(
        fail_reqs.load(Ordering::SeqCst),
        1,
        "Turn 2 must skip dial-503 upstream for remainder of WS session"
    );
    assert_eq!(ok_turns.load(Ordering::SeqCst), 2);

    let _ = client.close(None).await;
    proxy_task.abort();
    fail_task.abort();
    ok_task.abort();
}

#[tokio::test]
async fn responses_websocket_handshake_401_refreshes_once_and_second_401_notifies() {
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

    #[derive(Clone)]
    struct RefreshWsSigner {
        token: &'static str,
        on_unauth_calls: Arc<AtomicUsize>,
        on_retry_unauth_calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Signer for RefreshWsSigner {
        async fn sign(
            &self,
            mut shaped: ShapedRequest,
            capability: &mut SigningCapability,
        ) -> Result<SignedRequest, SignerError> {
            shaped.headers_mut().insert(
                http::header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {}", self.token)).unwrap(),
            );
            Ok(SignedRequest::from_shaped(shaped, capability))
        }

        async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
            self.on_unauth_calls.fetch_add(1, Ordering::SeqCst);
            RetryDecision::Refresh {
                new_signer: Arc::new(Self {
                    token: "ws-token-2",
                    on_unauth_calls: Arc::clone(&self.on_unauth_calls),
                    on_retry_unauth_calls: Arc::clone(&self.on_retry_unauth_calls),
                }),
            }
        }

        async fn on_retry_unauthorized(&self, _err: &UpstreamError) {
            self.on_retry_unauth_calls.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct Factory(Arc<AtomicUsize>, Arc<AtomicUsize>);
    impl ApiKeyAwareSignerFactory for Factory {
        fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
            Arc::new(Self(Arc::clone(&self.0), Arc::clone(&self.1)))
        }
    }
    #[async_trait]
    impl SignerFactory for Factory {
        async fn build(&self, _upstream: &cc_lb_domain::Upstream) -> Result<Arc<dyn Signer>, SignerError> {
            Ok(Arc::new(RefreshWsSigner {
                token: "ws-token-1",
                on_unauth_calls: Arc::clone(&self.0),
                on_retry_unauth_calls: Arc::clone(&self.1),
            }))
        }
    }

    #[allow(clippy::result_large_err)]
    async fn spawn_auth_ws_server(
        reject_second: bool,
    ) -> (Url, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let hits_conn = Arc::clone(&hits_srv);
                tokio::spawn(async move {
                    let result = tokio_tungstenite::accept_hdr_async(
                        stream,
                        |req: &Request, res: Response| -> Result<Response, ErrorResponse> {
                            hits_conn.fetch_add(1, Ordering::SeqCst);
                            let auth = req
                                .headers()
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default();
                            if !reject_second && auth == "Bearer ws-token-2" {
                                Ok(res)
                            } else {
                                Err(http::Response::builder()
                                    .status(401)
                                    .body(Some("expired".to_owned()))
                                    .unwrap())
                            }
                        },
                    )
                    .await;
                    if let Ok(mut ws) = result
                        && let Some(Ok(UpstreamMessage::Text(_))) = ws.next().await
                    {
                        let _ = ws
                            .send(UpstreamMessage::Text(
                                r#"{"type":"response.created","response":{"id":"resp_ok","object":"response","status":"in_progress","store":false}}"#.into(),
                            ))
                            .await;
                        let _ = ws
                            .send(UpstreamMessage::Text(
                                r#"{"type":"response.completed","response":{"id":"resp_ok","object":"response","status":"completed","store":false,"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}}"#.into(),
                            ))
                            .await;
                        while let Some(Ok(_)) = ws.next().await {}
                    }
                });
            }
        });
        (Url::parse(&format!("http://{addr}/")).unwrap(), hits, task)
    }

    // Case 1: 401 on initial dial -> refreshes once -> second dial connects & completes turn.
    let (url_ok, hits_ok, srv_ok) = spawn_auth_ws_server(false).await;
    let on_unauth_ok = Arc::new(AtomicUsize::new(0));
    let on_retry_ok = Arc::new(AtomicUsize::new(0));
    let state_ok = websocket_test_state(
        vec![websocket_upstream(1, "ws-refresh-ok", url_ok)],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(Factory(Arc::clone(&on_unauth_ok), Arc::clone(&on_retry_ok))),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let (proxy_ok, proxy_task_ok) = spawn_proxy_router(proxy_router(state_ok, 30)).await;
    let (mut client_ok, _) = connect_async(websocket_request(proxy_ok)).await.unwrap();
    client_ok
        .send(UpstreamMessage::Text(RESPONSE_CREATE.into()))
        .await
        .unwrap();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), client_ok.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let text = msg.to_text().unwrap();
        assert!(!text.contains("\"error\""), "unexpected error: {text}");
        if text.contains("response.completed") {
            break;
        }
    }
    assert_eq!(hits_ok.load(Ordering::SeqCst), 2);
    assert_eq!(on_unauth_ok.load(Ordering::SeqCst), 1);
    assert_eq!(on_retry_ok.load(Ordering::SeqCst), 0);
    let _ = client_ok.close(None).await;
    proxy_task_ok.abort();
    srv_ok.abort();

    // Case 2: 401 on initial dial -> refreshes once -> second 401 calls on_retry_unauthorized.
    let (url_fail, hits_fail, srv_fail) = spawn_auth_ws_server(true).await;
    let on_unauth_fail = Arc::new(AtomicUsize::new(0));
    let on_retry_fail = Arc::new(AtomicUsize::new(0));
    let state_fail = websocket_test_state(
        vec![websocket_upstream(2, "ws-refresh-fail", url_fail)],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(Factory(Arc::clone(&on_unauth_fail), Arc::clone(&on_retry_fail))),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let (proxy_fail, proxy_task_fail) = spawn_proxy_router(proxy_router(state_fail, 30)).await;
    let (mut client_fail, _) = connect_async(websocket_request(proxy_fail)).await.unwrap();
    client_fail
        .send(UpstreamMessage::Text(RESPONSE_CREATE.into()))
        .await
        .unwrap();
    let err = receive_error(&mut client_fail).await;
    assert_eq!(err["status"], 401);
    assert_eq!(hits_fail.load(Ordering::SeqCst), 2);
    assert_eq!(on_unauth_fail.load(Ordering::SeqCst), 1);
    assert_eq!(on_retry_fail.load(Ordering::SeqCst), 1);
    let _ = client_fail.close(None).await;
    proxy_task_fail.abort();
    srv_fail.abort();
}
