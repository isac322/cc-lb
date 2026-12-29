use super::*;

struct RealtimeKeySignerFactory;

impl ApiKeyAwareSignerFactory for RealtimeKeySignerFactory {
    fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> { Arc::new(Self) }
}

#[async_trait]
impl SignerFactory for RealtimeKeySignerFactory {
    async fn build(&self, upstream: &cc_lb_domain::Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        let kind = match upstream {
            cc_lb_domain::Upstream::GeminiDirect { .. } => cc_lb_signers::ProviderKeyKind::Gemini,
            _ => cc_lb_signers::ProviderKeyKind::Openai,
        };
        cc_lb_signers::ProviderKeySignerFactory::new(kind, "provider-test-credential")?
            .build(upstream).await
    }
}

struct HandshakeCapture {
    sender: Option<tokio::sync::oneshot::Sender<(String, HeaderMap)>>,
}

impl tokio_tungstenite::tungstenite::handshake::server::Callback for HandshakeCapture {
    fn on_request(
        mut self,
        request: &tokio_tungstenite::tungstenite::handshake::server::Request,
        response: tokio_tungstenite::tungstenite::handshake::server::Response,
    ) -> Result<
        tokio_tungstenite::tungstenite::handshake::server::Response,
        tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
    > {
        self.sender
            .take()
            .expect("handshake sender")
            .send((request.uri().to_string(), request.headers().clone()))
            .expect("handshake receiver");
        Ok(response)
    }
}

fn realtime_request(address: SocketAddr, path: &str) -> http::Request<()> {
    let mut request = websocket_request(address);
    *request.uri_mut() = format!("ws://{address}{path}").parse().expect("target URI");
    request
}

#[derive(Clone)]
struct LiveTestSignerFactory {
    fail_name: Option<String>,
    attempts: Arc<std::sync::Mutex<Vec<String>>>,
    name: Option<String>,
}

impl ApiKeyAwareSignerFactory for LiveTestSignerFactory {
    fn with_router_choice(&self, name: String) -> Arc<dyn SignerFactory> {
        self.attempts.lock().unwrap().push(name.clone());
        Arc::new(Self {
            fail_name: self.fail_name.clone(),
            attempts: Arc::clone(&self.attempts),
            name: Some(name),
        })
    }
}

#[async_trait]
impl SignerFactory for LiveTestSignerFactory {
    async fn build(
        &self,
        _upstream: &cc_lb_domain::Upstream,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        Ok(Arc::new(LiveTestSigner {
            fail: self.name.as_deref() == self.fail_name.as_deref(),
        }))
    }
}

struct LiveTestSigner {
    fail: bool,
}

#[async_trait]
impl Signer for LiveTestSigner {
    async fn sign(
        &self,
        mut shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        if self.fail {
            return Err(SignerError::SigningFailed {
                reason: "test mint failure".to_owned(),
            });
        }
        for name in ["authorization", "x-api-key", "x-goog-api-key"] {
            shaped.headers_mut().remove(name);
        }
        shaped.headers_mut().insert(
            "authorization",
            HeaderValue::from_static("Bearer vertex-test-token"),
        );
        Ok(SignedRequest::from_shaped(shaped, capability))
    }

    async fn on_unauthorized(&self, _error: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }
}

fn vertex_live_upstream(
    id: u128,
    name: &str,
    base_url: &str,
    kind: UpstreamKind,
    target: cc_lb_domain::VertexTarget,
) -> UpstreamRecord {
    let mut record = websocket_upstream(id, name, Url::parse(base_url).unwrap());
    record.kind = kind;
    record.vertex = Some(cc_lb_domain::VertexUpstreamConfig {
        target,
        api_version: cc_lb_domain::VertexApiVersion::V1Beta1,
        fallback_locations: Vec::new(),
    });
    record
}

fn regional_vertex_target() -> cc_lb_domain::VertexTarget {
    cc_lb_domain::VertexTarget::Regional {
        project_id: "project-123".into(),
        location: "us-central1".into(),
    }
}

#[tokio::test]
async fn qa_live_1_vertex_credential_live_uses_regional_bearer_endpoint_and_strips_client_auth() {
    let record = vertex_live_upstream(
        1,
        "vertex-credential",
        "http://vertex.local/",
        UpstreamKind::VertexCredential,
        regional_vertex_target(),
    );
    let state = websocket_test_state(
        vec![record],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(LiveTestSignerFactory {
            fail_name: None,
            attempts: Arc::new(std::sync::Mutex::new(Vec::new())),
            name: None,
        }),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let mut request = websocket_request("127.0.0.1:1".parse().unwrap());
    request.headers_mut().insert(
        "authorization",
        HeaderValue::from_static("Bearer client-token"),
    );
    request
        .headers_mut()
        .insert("x-goog-api-key", HeaderValue::from_static("client-key"));
    let auth = state
        .lifecycle
        .authenticate(request.headers())
        .await
        .expect("fixture authentication");
    let observation = state
        .lifecycle
        .begin_realtime_websocket(&auth, "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent");
    let session = state
        .lifecycle
        .prepare_realtime_websocket(
            &auth,
            observation,
            RealtimeWebSocketKind::Gemini,
            request.headers(),
            RealtimeWebSocketTarget {
                path: "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
                query: Some("key=client-key&alt=json"),
                model: Some("gemini-live"),
                codex_backend: false,
            },
            Bytes::from_static(br#"{"setup":{"model":"models/gemini-live"}}"#),
        )
        .await
        .expect("Vertex Live session");
    assert_eq!(session.url.scheme(), "wss");
    assert_eq!(session.url.host_str(), Some("vertex.local"));
    assert_eq!(
        session.url.path(),
        "/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent"
    );
    assert_eq!(
        session.headers.get("authorization").unwrap(),
        "Bearer vertex-test-token"
    );
    assert!(session.headers.get("x-api-key").is_none());
    assert!(session.headers.get("x-goog-api-key").is_none());
    assert!(session.vertex_config().is_some());
}

#[tokio::test]
async fn qa_live_2_vertex_live_rewrites_text_and_binary_setup_models_only() {
    let record = vertex_live_upstream(
        2,
        "vertex-credential",
        "http://vertex.local/",
        UpstreamKind::VertexCredential,
        regional_vertex_target(),
    );
    let state = websocket_test_state(
        vec![record],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(LiveTestSignerFactory {
            fail_name: None,
            attempts: Arc::new(std::sync::Mutex::new(Vec::new())),
            name: None,
        }),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let request = websocket_request("127.0.0.1:1".parse().unwrap());
    let auth = state
        .lifecycle
        .authenticate(request.headers())
        .await
        .expect("fixture authentication");
    let observation = state.lifecycle.begin_realtime_websocket(
        &auth,
        "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
    );
    let session = state
        .lifecycle
        .prepare_realtime_websocket(
            &auth,
            observation,
            RealtimeWebSocketKind::Gemini,
            request.headers(),
            RealtimeWebSocketTarget {
                path: "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
                query: None,
                model: Some("gemini-live"),
                codex_backend: false,
            },
            Bytes::from_static(br#"{"setup":{"model":"models/gemini-live"}}"#),
        )
        .await
        .expect("Vertex Live session");
    let cfg = session.vertex_config().expect("session retains Vertex config");
    let expected = r#"{"setup":{"model":"projects/project-123/locations/us-central1/publishers/google/models/gemini-live","generationConfig":{"temperature":0.3}}}"#;
    let text = UpstreamMessage::Text(
        r#"{"setup":{"model":"models/gemini-live","generationConfig":{"temperature":0.3}}}"#.into(),
    );
    let rewritten_text =
        crate::app::realtime_websocket::rewrite_vertex_live_setup_message(text, cfg)
            .expect("text rewrite");
    assert_eq!(rewritten_text.to_text().expect("text frame"), expected);
    let binary = UpstreamMessage::Binary(Bytes::from_static(
        br#"{"setup":{"model":"models/gemini-live","generationConfig":{"temperature":0.3}}}"#,
    ));
    let rewritten_binary =
        crate::app::realtime_websocket::rewrite_vertex_live_setup_message(binary, cfg)
            .expect("binary rewrite");
    assert_eq!(rewritten_binary.into_data(), expected.as_bytes());
}

#[tokio::test]
async fn qa_live_3_express_vertex_pool_is_rejected_before_upgrade() {
    let record = vertex_live_upstream(
        3,
        "vertex-express",
        "http://127.0.0.1:1/",
        UpstreamKind::VertexApiKey,
        cc_lb_domain::VertexTarget::Express,
    );
    let router = websocket_test_router(vec![record], TerminalStrategy::FirstPick).await;
    let (proxy, task) = spawn_proxy_router(router).await;
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(proxy, native_websocket_path(true))),
    )
    .await
    .expect("Express rejection arrives")
    .expect_err("Express Vertex must not upgrade");
    let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
        panic!("HTTP rejection expected");
    };
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: serde_json::Value =
        serde_json::from_slice(response.body().as_ref().expect("error body")).unwrap();
    assert_eq!(body["error"]["type"], "route_no_upstream_after_filter");
    task.abort();
}

#[tokio::test]
async fn qa_live_4_vertex_live_retries_one_alternate_after_mint_failure() {
    let attempts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let first = vertex_live_upstream(
        4,
        "vertex-first",
        "http://first.vertex.local/",
        UpstreamKind::VertexCredential,
        regional_vertex_target(),
    );
    let second = vertex_live_upstream(
        5,
        "vertex-second",
        "http://second.vertex.local/",
        UpstreamKind::VertexCredential,
        regional_vertex_target(),
    );
    let state = websocket_test_state(
        vec![first, second],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(LiveTestSignerFactory {
            fail_name: Some("vertex-first".to_owned()),
            attempts: Arc::clone(&attempts),
            name: None,
        }),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let request = websocket_request("127.0.0.1:1".parse().unwrap());
    let auth = state
        .lifecycle
        .authenticate(request.headers())
        .await
        .expect("fixture authentication");
    let observation = state.lifecycle.begin_realtime_websocket(
        &auth,
        "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
    );
    let session = state
        .lifecycle
        .prepare_realtime_websocket(
            &auth,
            observation,
            RealtimeWebSocketKind::Gemini,
            request.headers(),
            RealtimeWebSocketTarget {
                path: "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
                query: None,
                model: Some("gemini-live"),
                codex_backend: false,
            },
            Bytes::from_static(br#"{"setup":{"model":"models/gemini-live"}}"#),
        )
        .await
        .expect("alternate Vertex Live session");
    assert_eq!(session.candidate.upstream_id, Uuid::from_u128(5));
    assert_eq!(
        &*attempts.lock().unwrap(),
        &["vertex-first".to_owned(), "vertex-second".to_owned()]
    );
}

#[tokio::test]
async fn qa_live_5_gemini_api_key_live_route_remains_unchanged() {
    let mut record = websocket_upstream(
        6,
        "gemini-api-key",
        Url::parse("http://gemini.local/").unwrap(),
    );
    record.kind = UpstreamKind::GeminiApiKey;
    let state = websocket_test_state(
        vec![record],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(RealtimeKeySignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let request = websocket_request("127.0.0.1:1".parse().unwrap());
    let auth = state
        .lifecycle
        .authenticate(request.headers())
        .await
        .expect("fixture authentication");
    let observation = state.lifecycle.begin_realtime_websocket(
        &auth,
        "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
    );
    let session = state
        .lifecycle
        .prepare_realtime_websocket(
            &auth,
            observation,
            RealtimeWebSocketKind::Gemini,
            request.headers(),
            RealtimeWebSocketTarget {
                path: "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
                query: None,
                model: Some("gemini-live"),
                codex_backend: false,
            },
            Bytes::from_static(br#"{"setup":{"model":"models/gemini-live"}}"#),
        )
        .await
        .expect("Gemini API-key Live session");
    assert_eq!(session.candidate.upstream_id, Uuid::from_u128(6));
    assert_eq!(session.url.scheme(), "ws");
    assert_eq!(
        session.headers.get("x-goog-api-key").unwrap(),
        "provider-test-credential"
    );
    assert!(session.vertex_config().is_none());
}

#[tokio::test]
async fn realtime_and_live_reject_authentication_before_upgrade_or_connect() {
    for (path, provider) in [
        (
            "/openai/v1/realtime?model=gpt-realtime",
            cc_lb_domain::Provider::Openai,
        ),
        (
            "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
            cc_lb_domain::Provider::Gemini,
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("provider listener");
        let address = listener.local_addr().unwrap();
        let mut record = websocket_upstream(
            1,
            "provider",
            Url::parse(&format!("http://{address}/")).unwrap(),
        );
        if provider == cc_lb_domain::Provider::Gemini {
            record.kind = UpstreamKind::GeminiApiKey;
        }
        let router = websocket_test_router(vec![record], TerminalStrategy::FirstPick).await;
        let (proxy, task) = spawn_proxy_router(router).await;
        let mut request = realtime_request(proxy, path);
        request.headers_mut().remove("x-api-key");
        let error = tokio::time::timeout(Duration::from_secs(5), connect_async(request))
            .await
            .unwrap()
            .unwrap_err();
        let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
            panic!("HTTP auth rejection expected")
        };
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let body: serde_json::Value =
            serde_json::from_slice(response.body().as_ref().expect("error body"))
                .expect("auth response is JSON");
        match provider {
            cc_lb_domain::Provider::Openai => {
                assert!(body["error"].is_object());
                assert!(body.get("type").is_none());
            }
            cc_lb_domain::Provider::Gemini => {
                assert!(body["error"]["code"].is_u64());
                assert!(body["error"]["status"].is_string());
            }
            cc_lb_domain::Provider::Anthropic
                | cc_lb_domain::Provider::Xai
                | cc_lb_domain::Provider::Muse => unreachable!("fixture covers both routes"),
        }
        assert!(
            listener.accept().now_or_never().is_none(),
            "unauthenticated caller never connects to provider"
        );
        task.abort();
    }
}

#[tokio::test]
async fn realtime_requires_an_allowed_model_before_provider_selection() {
    let router = websocket_test_router_with_allowed_models(
        vec![websocket_upstream(
            1,
            "openai",
            Url::parse("http://127.0.0.1:1/").expect("provider URL parses"),
        )],
        TerminalStrategy::FirstPick,
        vec!["allowed-model".to_owned()],
    )
    .await;
    let (proxy, task) = spawn_proxy_router(router).await;

    for (path, expected_status, expected_code) in [
        (
            "/openai/v1/realtime",
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
        ),
        // The later `session.update` could name any model.
        (
            "/openai/v1/realtime?intent=transcription",
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
        ),
        (
            "/openai/v1/realtime?model=blocked-model",
            StatusCode::FORBIDDEN,
            "model_not_allowed",
        ),
    ] {
        let error = tokio::time::timeout(Duration::from_secs(5), connect_async(realtime_request(proxy, path)))
            .await
            .expect("model admission response arrives")
            .expect_err("model admission rejects before upgrade");
        let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
            panic!("HTTP model admission rejection expected");
        };
        assert_eq!(response.status(), expected_status);
        let body: serde_json::Value =
            serde_json::from_slice(response.body().as_ref().expect("error body")).unwrap();
        assert_eq!(body["error"]["code"], expected_code);
    }

    task.abort();
}

#[tokio::test]
async fn realtime_sideband_without_affinity_fails_closed_before_provider_connect() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("provider listener");
    let address = listener.local_addr().expect("provider address");
    let router = websocket_test_router(
        vec![websocket_upstream(
            1,
            "provider",
            Url::parse(&format!("http://{address}/")).expect("provider URL"),
        )],
        TerminalStrategy::FirstPick,
    )
    .await;
    let (proxy, task) = spawn_proxy_router(router).await;

    let error = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(
            proxy,
            "/openai/v1/realtime?call_id=rtc_unbound",
        )),
    )
    .await
    .expect("sideband rejection arrives")
    .expect_err("unbound sideband call must not upgrade");
    let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
        panic!("HTTP sideband rejection expected");
    };
    // This router has no affinity store, so ownership cannot be checked at all:
    // the call fails closed as unavailable rather than as an unknown call.
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: serde_json::Value =
        serde_json::from_slice(response.body().as_ref().expect("error body"))
            .expect("JSON error body");
    assert_eq!(body["error"]["type"], "server_error");
    assert_eq!(
        body["error"]["message"],
        "upstream affinity is unavailable for opaque request content"
    );
    assert!(listener.accept().now_or_never().is_none());
    task.abort();
}

#[tokio::test]
async fn gemini_live_rejects_unsupported_operation_before_upgrade() {
    use cc_lb_request_log::{RequestEventKind, RequestEventUpdate};
    use cc_lb_storage_api::RequestEventStreamFilters;

    let bus = Arc::new(cc_lb_control::InMemoryBus::new());
    let mut updates = bus.subscribe();
    let state = native_websocket_observed_state(
        "127.0.0.1:1".parse().unwrap(),
        true,
        bus.clone(),
        None,
    )
    .await;
    replace_websocket_upstreams(&state, Vec::new());
    let storage = state.storage.clone();
    let assembler = cc_lb_event_pipeline::spawn_request_event_assembler(
        bus.attach_lifecycle_assembler(128),
        storage.clone(),
        Some(bus),
        Arc::new(cc_lb_observability::NoopMetricsHook),
    );
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(proxy, "/gemini/ws/unsupported")),
    )
    .await
    .unwrap()
    .unwrap_err();
    let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
        panic!("HTTP operation rejection expected")
    };
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let RequestEventUpdate::Final(_) = updates.recv().await.unwrap() {
                break;
            }
        }
    })
    .await
    .expect("unsupported operation persists a final request event");
    assembler.shutdown().await;
    let cursor = storage.current_request_event_cursor().await.unwrap();
    let rows = storage
        .query_request_events_between_cursors(0, cursor, 10, &RequestEventStreamFilters::default())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0].1;
    assert_eq!(row.status, 404);
    assert_eq!(row.error_code.as_deref(), Some("operation_not_supported"));
    assert_eq!(row.event_kind, Some(RequestEventKind::Other));
    assert_eq!(row.ingress_provider, Some(cc_lb_domain::Provider::Gemini));
    assert!(row.upstream_id.is_none());
    let body = response.body().as_ref().expect("error body");
    let body: serde_json::Value = serde_json::from_slice(body).expect("JSON error body");
    assert_eq!(body["error"]["code"], 404);
    assert_eq!(body["error"]["type"], "operation_not_supported");
    assert_eq!(body["error"]["status"], "NOT_FOUND");
    assert_eq!(
        body["error"]["message"],
        "GET /ws/unsupported is not supported by cc-lb yet",
    );
    task.abort();
}

#[tokio::test]
async fn gemini_live_rejects_without_eligible_api_key_upstream_before_upgrade() {
    let base_url = Url::parse("http://127.0.0.1:1/").unwrap();
    let mut oauth = websocket_upstream(1, "oauth-only", base_url.clone());
    oauth.kind = UpstreamKind::GeminiOauth;
    let mut disabled = websocket_upstream(2, "disabled-key", base_url.clone());
    disabled.kind = UpstreamKind::GeminiApiKey;
    disabled.enabled = false;
    let mut deleted = websocket_upstream(3, "deleted-key", base_url.clone());
    deleted.kind = UpstreamKind::GeminiApiKey;
    deleted.deleted_at_unix_secs = Some(1);
    let other_provider = websocket_upstream(4, "openai-key", base_url);
    for records in [
        Vec::new(),
        vec![oauth],
        vec![disabled],
        vec![deleted],
        vec![other_provider],
    ] {
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let state = native_websocket_observed_state(
            "127.0.0.1:1".parse().unwrap(),
            true,
            bus,
            None,
        )
        .await;
        replace_websocket_upstreams(&state, records);
        let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            connect_async(realtime_request(proxy, native_websocket_path(true))),
        )
        .await
        .expect("local routing rejection arrives")
        .expect_err("ineligible Live request must not upgrade");
        let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
            panic!("HTTP routing rejection expected")
        };
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert!(
            response.headers()["content-type"]
                .to_str()
                .unwrap()
                .starts_with("application/json"),
        );
        let body: serde_json::Value =
            serde_json::from_slice(response.body().as_ref().expect("error body")).unwrap();
        assert_eq!(body["error"]["code"], 503);
        assert_eq!(body["error"]["status"], "UNAVAILABLE");
        assert_eq!(body["error"]["type"], "route_no_upstream_after_filter");
        assert_eq!(body["error"]["message"], "no eligible provider API-key upstream");
        let (client_status, reason, internal_errors) =
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let LifecycleEvent::RequestTerminated {
                        client_status,
                        reason,
                        internal_errors,
                        ..
                    } = events.recv().await.unwrap()
                    {
                        break (client_status, reason, internal_errors);
                    }
                }
            })
            .await
            .expect("local rejection terminates the lifecycle");
        assert_eq!(client_status, 503);
        assert_eq!(
            reason,
            cc_lb_lifecycle::TerminationReason::ErrorCode(
                "route_no_upstream_after_filter".to_owned(),
            ),
        );
        assert!(internal_errors.iter().any(|error| {
            error.stage == cc_lb_domain::InternalErrorStage::RouterFilter
                && error.kind == cc_lb_domain::InternalErrorKind::Unavailable
        }));
        task.abort();
    }
}

/// A cache in which every subscription used up its weekly quota.
#[derive(Debug)]
struct ExhaustedQuota {
    resets_at_unix_secs: u64,
}

impl cc_lb_control::SubscriptionQuotaCacheLike for ExhaustedQuota {
    fn upsert_observation(&self, _: &cc_lb_storage_api::SubscriptionQuotaSample) {}

    fn snapshot_for_upstream(
        &self,
        _: Uuid,
        _: u64,
        max_staleness_secs: u64,
    ) -> Vec<cc_lb_domain::SubscriptionQuotaCandidateSnapshot> {
        let snapshot = serde_json::json!({
            "window": "7d",
            "state": "fresh",
            "status": "rejected",
            "resets_at_unix_secs": self.resets_at_unix_secs,
            "max_staleness_secs": max_staleness_secs,
        });
        vec![serde_json::from_value(snapshot).expect("snapshot parses")]
    }
}

#[tokio::test]
async fn realtime_upgrade_refused_for_quota_tells_http_clients_not_to_retry() {
    use cc_lb_engine::builtin_filters::subscription_preference::SubscriptionPreferenceFilter;

    let state = native_websocket_observed_state(
        "127.0.0.1:1".parse().unwrap(),
        false,
        Arc::new(cc_lb_control::InMemoryBus::new()),
        None,
    )
    .await;
    let resets_at_unix_secs = cc_lb_clock::unix_secs(state.clock.now()) + 86_400;
    let principal_view = Arc::new(PrincipalView::for_tests(
        TEST_PRINCIPAL,
        true,
        vec!["*".to_owned()],
        Vec::new(),
        HashMap::from([(
            TEST_PRINCIPAL.to_owned(),
            (
                Some(Arc::new(RouterPipelineCache {
                    user_filters: vec![Arc::new(SubscriptionPreferenceFilter::with_clock(
                        state.clock.clone(),
                    ))],
                    terminal: TerminalStrategy::FirstPick,
                    instantiation_error: None,
                    provider_filters: None,
                })),
                DialectCache::Inherit,
            ),
        )]),
    ));
    let base_url = Url::parse("http://127.0.0.1:1/").unwrap();
    let kind = UpstreamKind::OpenaiOauth;
    let subscriptions = [1, 2].map(|id| UpstreamRecord {
        kind,
        credential_mode: kind.default_credential_mode(),
        ..websocket_upstream(id, &format!("sub-{id}"), base_url.clone())
    });
    let view = state.dynamic_view.load();
    state.dynamic_view.store(
        cc_lb_control::DynamicViewBuilder::from_view(&view)
            .principal_view(principal_view)
            .subscription_quota_cache(Arc::new(ExhaustedQuota {
                resets_at_unix_secs,
            }))
            .upstream_records(subscriptions.into())
            .build(),
    );
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;

    let error = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(proxy, native_websocket_path(false))),
    )
    .await
    .expect("local routing rejection arrives")
    .expect_err("an exhausted pool must not upgrade");

    let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
        panic!("HTTP routing rejection expected, got {error:?}")
    };
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(response.headers()["x-should-retry"], "false");
    let body: serde_json::Value =
        serde_json::from_slice(response.body().as_ref().expect("error body")).unwrap();
    assert_eq!(body["error"]["type"], "usage_limit_reached");
    assert_eq!(body["error"]["resets_at"], resets_at_unix_secs);
    assert_eq!(
        body["headers"]["retry-after"],
        response.headers()["retry-after"].to_str().unwrap()
    );
    assert!(body["headers"].get("x-should-retry").is_none());
    task.abort();
}

#[tokio::test]
async fn realtime_and_live_pin_relay_binary_and_propagate_provider_close() {
    for gemini in [false, true] {
        let first_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let first_address = first_listener.local_addr().unwrap();
        let second_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let second_address = second_listener.local_addr().unwrap();
        let (handshake_tx, handshake_rx) = tokio::sync::oneshot::channel();
        let first_task = tokio::spawn(async move {
            let (stream, _) = first_listener.accept().await.unwrap();
            let mut provider = tokio_tungstenite::accept_hdr_async(
                stream,
                HandshakeCapture {
                    sender: Some(handshake_tx),
                },
            )
            .await
            .unwrap();
            if gemini {
                let setup = provider.next().await.unwrap().unwrap();
                assert_eq!(setup.to_text().unwrap(), r#"{"setup":{"model":"models/gemini-live"}}"#);
            }
            for _ in 0..2 {
                let message = provider.next().await.unwrap().unwrap();
                provider.send(message).await.unwrap();
            }
            provider.send(UpstreamMessage::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away,
                reason: "provider session ended".into(),
            }))).await.unwrap();
        });
        let kind = if gemini { UpstreamKind::GeminiApiKey } else { UpstreamKind::OpenaiApiKey };
        let mut first = websocket_upstream(1, "first-provider", Url::parse(&format!("http://{first_address}/")).unwrap());
        first.kind = kind;
        let mut second = websocket_upstream(2, "second-provider", Url::parse(&format!("http://{second_address}/")).unwrap());
        second.kind = kind;
        let mut oauth = second.clone();
        oauth.id = Uuid::from_u128(3);
        oauth.name = "ineligible-oauth".to_owned();
        oauth.kind = if gemini { UpstreamKind::GeminiOauth } else { UpstreamKind::OpenaiOauth };
        let drain = DrainController::new();
        let router = websocket_test_router_with_signer(vec![oauth, first, second], TerminalStrategy::FirstPick, drain.clone(), Arc::new(RealtimeKeySignerFactory)).await;
        let (proxy, task) = spawn_proxy_router(router).await;
        let path = if gemini {
            "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key=caller-secret&alt=json"
        } else { "/openai/v1/realtime?model=gpt-realtime&key=caller-secret" };
        let mut request = realtime_request(proxy, path);
        request.headers_mut().insert("openai-beta", HeaderValue::from_static("realtime=v1"));
        let (mut client, response) = tokio::time::timeout(Duration::from_secs(5), connect_async(request)).await.unwrap().unwrap();
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        if gemini { client.send(UpstreamMessage::Text(r#"{"setup":{"model":"models/gemini-live"}}"#.into())).await.unwrap(); }
        let (target, headers) = tokio::time::timeout(Duration::from_secs(5), handshake_rx).await.unwrap().unwrap();
        assert!(!target.contains("caller-secret"));
        assert!(!target.contains("key="));
        if gemini {
            assert_eq!(target, "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?alt=json");
            assert_eq!(headers["x-goog-api-key"], "provider-test-credential");
        } else {
            assert_eq!(target, "/v1/realtime?model=gpt-realtime");
            assert_eq!(headers["authorization"], "Bearer provider-test-credential");
            assert_eq!(headers["openai-beta"], "realtime=v1");
        }
        for message in [UpstreamMessage::Text("unchanged text".into()), UpstreamMessage::Binary(Bytes::from_static(&[0, 1, 255]))] {
            client.send(message.clone()).await.unwrap();
            assert_eq!(tokio::time::timeout(Duration::from_secs(5), client.next()).await.unwrap().unwrap().unwrap(), message);
        }
        let close = tokio::time::timeout(Duration::from_secs(5), client.next()).await.unwrap().unwrap().unwrap();
        let UpstreamMessage::Close(Some(close)) = close else { panic!("provider close frame expected") };
        assert_eq!(u16::from(close.code), 1001);
        assert_eq!(close.reason.as_str(), "provider session ended");
        first_task.await.unwrap();
        assert!(!drain.await_drained(Duration::from_secs(5)).await);
        assert!(second_listener.accept().now_or_never().is_none(), "never reconnect or fail over mid-session");
        task.abort();
    }
}

#[tokio::test]
async fn realtime_client_close_reaches_pinned_provider() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let close = socket.next().await.unwrap().unwrap();
        let UpstreamMessage::Close(Some(close)) = close else { panic!("client close must propagate") };
        assert_eq!(u16::from(close.code), 1000);
        assert_eq!(close.reason.as_str(), "client finished");
    });
    let router = websocket_test_router(vec![websocket_upstream(1, "provider", Url::parse(&format!("http://{address}/")).unwrap())], TerminalStrategy::FirstPick).await;
    let (proxy, task) = spawn_proxy_router(router).await;
    let (mut client, _) = connect_async(realtime_request(proxy, "/openai/v1/realtime?model=gpt-realtime")).await.unwrap();
    client.send(UpstreamMessage::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
        code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal, reason: "client finished".into(),
    }))).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), provider).await.unwrap().unwrap();
    task.abort();
}

#[tokio::test]
async fn live_waiting_for_setup_and_realtime_active_connections_respect_drain() {
    use cc_lb_request_log::RequestEventUpdate;
    use cc_lb_storage_api::RequestEventStreamFilters;

    let bus = Arc::new(cc_lb_control::InMemoryBus::new());
    let mut events = bus.subscribe_lifecycle();
    let mut updates = bus.subscribe();
    let state = native_websocket_observed_state(
        "127.0.0.1:1".parse().unwrap(),
        true,
        bus.clone(),
        None,
    )
    .await;
    let drain = state.drain_controller.clone();
    let storage = state.storage.clone();
    let assembler = cc_lb_event_pipeline::spawn_request_event_assembler(
        bus.attach_lifecycle_assembler(128),
        storage.clone(),
        Some(bus),
        Arc::new(cc_lb_observability::NoopMetricsHook),
    );
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let (mut client, response) =
        connect_async(realtime_request(proxy, native_websocket_path(true)))
            .await
            .unwrap();
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    drain.trigger();
    let message = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .expect("draining closes the waiting Live connection");
    assert!(matches!(message, Some(Ok(UpstreamMessage::Close(_))) | None));
    assert!(!drain.await_drained(Duration::from_secs(5)).await);
    let (client_status, reason, internal_errors) =
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let LifecycleEvent::RequestTerminated {
                    client_status,
                    reason,
                    internal_errors,
                    ..
                } = events.recv().await.unwrap()
                {
                    break (client_status, reason, internal_errors);
                }
            }
        })
        .await
        .expect("draining the waiting Live connection terminates its lifecycle");
    assert_eq!(client_status, 101);
    assert_eq!(
        reason,
        cc_lb_lifecycle::TerminationReason::ErrorCode("drain_rejected".to_owned()),
    );
    assert!(internal_errors.iter().any(|error| {
        error.stage == cc_lb_domain::InternalErrorStage::Relay
            && error.kind == cc_lb_domain::InternalErrorKind::Unavailable
            && error.message.as_deref() == Some("server is draining")
    }));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let RequestEventUpdate::Final(_) = updates.recv().await.unwrap() {
                break;
            }
        }
    })
    .await
    .expect("draining persists the final Live request event");
    assembler.shutdown().await;
    let cursor = storage.current_request_event_cursor().await.unwrap();
    let rows = storage
        .query_request_events_between_cursors(0, cursor, 10, &RequestEventStreamFilters::default())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1.status, 101);
    assert_eq!(rows[0].1.error_code.as_deref(), Some("drain_rejected"));
    task.abort();

    let bus = Arc::new(cc_lb_control::InMemoryBus::new());
    let state = native_websocket_observed_state(
        "127.0.0.1:1".parse().unwrap(),
        true,
        bus.clone(),
        None,
    )
    .await;
    state.drain_controller.trigger();
    let mut events = bus.subscribe_lifecycle();
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(proxy, native_websocket_path(true))),
    )
    .await
    .expect("pre-authentication drain rejection arrives")
    .expect_err("draining server must reject before upgrade");
    let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
        panic!("HTTP drain rejection expected");
    };
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty),
    ));
    task.abort();
}

const PROVIDER_BODY_SENTINEL: &str = "provider-body-sentinel-must-not-escape";

struct RejectingHandshake {
    status: StatusCode,
}

impl tokio_tungstenite::tungstenite::handshake::server::Callback for RejectingHandshake {
    fn on_request(
        self,
        _request: &tokio_tungstenite::tungstenite::handshake::server::Request,
        _response: tokio_tungstenite::tungstenite::handshake::server::Response,
    ) -> Result<
        tokio_tungstenite::tungstenite::handshake::server::Response,
        tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
    > {
        // Keep the provider rejection a valid RFC 6455 HTTP response so the
        // proxy can preserve its provider status for the downstream handshake.
        // QA-04: an invalid wire value such as [0xff] cannot be represented by
        // a contract-faithful mock response; tungstenite rejects that response
        // before the proxy's header filtering path can be exercised.
        let response = http::Response::builder()
            .status(self.status)
            .header("retry-after", "17")
            .header("x-ratelimit-limit", "100")
            .header("x-ratelimit-remaining", "99")
            .header("x-ratelimit-reset", "1700000000")
            .header("cookie", "provider-cookie-secret")
            .header("authorization", "Bearer provider-auth-secret")
            .body(Some(PROVIDER_BODY_SENTINEL.to_owned()))
            .expect("provider rejection response");
        Err(response)
    }
}

async fn rejecting_provider(
    status: StatusCode,
) -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("provider listener");
    let address = listener.local_addr().expect("provider address");
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed_attempts = attempts.clone();
    let task = tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.expect("provider accepts TCP");
            observed_attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let _ = tokio_tungstenite::accept_hdr_async(
                stream,
                RejectingHandshake { status },
            )
            .await;
        }
    });
    (address, attempts, task)
}

async fn accepting_provider() -> (SocketAddr, Arc<std::sync::atomic::AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("provider listener");
    let address = listener.local_addr().expect("provider address");
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed_attempts = attempts.clone();
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            observed_attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let Ok(mut provider) = tokio_tungstenite::accept_async(stream).await else {
                continue;
            };
            provider
                .send(UpstreamMessage::Text(
                    r#"{"type":"provider_ready"}"#.into(),
                ))
                .await
                .expect("provider ready frame sends");
            while provider.next().await.is_some() {}
        }
    });
    (address, attempts, task)
}

fn assert_same_websocket_host(failing: &Url, healthy: &Url) {
    assert_eq!(
        failing.host_str(),
        healthy.host_str(),
        "regression requires same-host provider URLs"
    );
}

fn assert_distinct_websocket_upstreams(failing: &UpstreamRecord, healthy: &UpstreamRecord) {
    assert_ne!(
        failing.id, healthy.id,
        "regression requires distinct upstream identities"
    );
}

fn provider_ready_message() -> UpstreamMessage {
    UpstreamMessage::Text(r#"{"type":"provider_ready"}"#.into())
}

fn assert_safe_http_rejection(response: &http::Response<Option<Vec<u8>>>, status: StatusCode) {
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()["retry-after"], "17");
    assert_eq!(response.headers()["x-ratelimit-limit"], "100");
    assert_eq!(response.headers()["x-ratelimit-remaining"], "99");
    assert_eq!(response.headers()["x-ratelimit-reset"], "1700000000");
    assert!(!response.headers().contains_key("cookie"));
    assert!(!response.headers().contains_key("authorization"));
    let body = response.body().as_ref().expect("provider rejection body");
    let value: serde_json::Value = serde_json::from_slice(body).expect("proxy error JSON");
    assert_eq!(value["error"]["code"], "upstream_unavailable");
    assert_ne!(value["error"]["code"], "authentication_error");
    assert!(
        !String::from_utf8_lossy(body).contains(PROVIDER_BODY_SENTINEL),
        "provider body must not escape the proxy"
    );
}

fn assert_safe_json_rejection(
    value: &serde_json::Value,
    status: StatusCode,
    expect_headers: bool,
) {
    assert_eq!(value["status"], status.as_u16());
    assert_eq!(value["error"]["code"], "upstream_unavailable");
    assert_ne!(value["error"]["code"], "authentication_error");
    assert!(
        !value.to_string().contains(PROVIDER_BODY_SENTINEL),
        "provider body must not escape the proxy"
    );
    let Some(headers) = value.get("headers").and_then(serde_json::Value::as_object) else {
        assert!(!expect_headers, "safe provider headers should be retained");
        return;
    };
    assert!(expect_headers);
    assert_eq!(headers["retry-after"], "17");
    assert_eq!(headers["x-ratelimit-limit"], "100");
    assert_eq!(headers["x-ratelimit-remaining"], "99");
    assert_eq!(headers["x-ratelimit-reset"], "1700000000");
    assert!(!headers.contains_key("cookie"));
    assert!(!headers.contains_key("authorization"));
    assert!(headers.len() <= 32);
    for value in headers.values() {
        let value = value.as_str().expect("serialized safe headers are strings");
        assert!(value.len() <= 1024);
    }
}

async fn openai_rejection_attempt(
    proxy: SocketAddr,
    expected_status: StatusCode,
) -> http::Response<Option<Vec<u8>>> {
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(proxy, "/openai/v1/realtime?model=gpt-realtime")),
    )
    .await
    .expect("OpenAI handshake response arrives")
    .expect_err("provider rejection must not upgrade");
    let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
        panic!("OpenAI provider rejection must be an HTTP response");
    };
    let response = *response;
    assert_safe_http_rejection(&response, expected_status);
    response
}

async fn gemini_rejection_attempt(proxy: SocketAddr, expected_status: StatusCode) {
    let (mut client, response) = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(
            proxy,
            "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
        )),
    )
    .await
    .expect("Gemini downstream handshake arrives")
    .expect("Gemini downstream handshake succeeds before provider connect");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    client
        .send(UpstreamMessage::Text(
            r#"{"setup":{"model":"models/gemini-live"}}"#.into(),
        ))
        .await
        .expect("Gemini setup sends");
    let message = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .expect("Gemini rejection arrives")
        .expect("Gemini rejection message exists")
        .expect("Gemini rejection message decodes");
    let UpstreamMessage::Close(Some(close)) = message else {
        panic!("a Live rejection must be a close frame, got {message:?}");
    };
    let expected_code = if expected_status == StatusCode::UNAUTHORIZED {
        1008
    } else {
        1011
    };
    assert_eq!(u16::from(close.code), expected_code, "{expected_status}");
    assert!(!close.reason.is_empty());
    assert!(
        !close.reason.contains(PROVIDER_BODY_SENTINEL),
        "provider body must not escape the proxy"
    );
}

#[tokio::test]
async fn gemini_live_provider_503_persists_upstream_error_classification() {
    use cc_lb_request_log::RequestEventUpdate;
    use cc_lb_storage_api::RequestEventStreamFilters;

    let (address, attempts, provider_task) =
        rejecting_provider(StatusCode::SERVICE_UNAVAILABLE).await;
    let bus = Arc::new(cc_lb_control::InMemoryBus::new());
    let mut updates = bus.subscribe();
    let state = native_websocket_observed_state(address, true, bus.clone(), None).await;
    let storage = state.storage.clone();
    let assembler = cc_lb_event_pipeline::spawn_request_event_assembler(
        bus.attach_lifecycle_assembler(128),
        storage.clone(),
        Some(bus),
        Arc::new(cc_lb_observability::NoopMetricsHook),
    );
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    gemini_rejection_attempt(proxy, StatusCode::SERVICE_UNAVAILABLE).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let RequestEventUpdate::Final(_) = updates.recv().await.unwrap() {
                break;
            }
        }
    })
    .await
    .expect("provider rejection persists a final Live request event");
    assembler.shutdown().await;
    let cursor = storage.current_request_event_cursor().await.unwrap();
    let rows = storage
        .query_request_events_between_cursors(0, cursor, 10, &RequestEventStreamFilters::default())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    // The client was already upgraded when the provider refused.
    assert_eq!(rows[0].1.status, 101);
    assert_eq!(rows[0].1.error_code.as_deref(), Some("upstream_5xx"));
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 1);
    task.abort();
    provider_task.abort();
}

#[tokio::test]
async fn websocket_handshake_openai_provider_500_opens_local_breaker() {
    let (address, attempts, provider_task) = rejecting_provider(StatusCode::INTERNAL_SERVER_ERROR).await;
    let mut record = websocket_upstream(
        1,
        "openai-rejecting-provider",
        Url::parse(&format!("http://{address}/")).expect("provider URL"),
    );
    record.kind = UpstreamKind::OpenaiApiKey;
    let router = websocket_test_router_with_signer(
        vec![record],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(RealtimeKeySignerFactory),
    )
    .await;
    let (proxy, task) = spawn_proxy_router(router).await;

    for _ in 0..3 {
        openai_rejection_attempt(proxy, StatusCode::INTERNAL_SERVER_ERROR).await;
    }
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(proxy, "/openai/v1/realtime?model=gpt-realtime")),
    )
    .await
    .expect("local breaker response arrives")
    .expect_err("open circuit must reject before upgrade");
    let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
        panic!("local breaker rejection must be an HTTP response");
    };
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = response.body().as_ref().expect("local breaker body");
    let value: serde_json::Value =
        serde_json::from_slice(body).expect("local breaker body is JSON");
    assert_safe_json_rejection(&value, StatusCode::BAD_GATEWAY, false);
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
    task.abort();
    provider_task.abort();
}

#[tokio::test]
async fn websocket_handshake_gemini_provider_500_opens_local_breaker() {
    let (address, attempts, provider_task) = rejecting_provider(StatusCode::INTERNAL_SERVER_ERROR).await;
    let mut record = websocket_upstream(
        1,
        "gemini-rejecting-provider",
        Url::parse(&format!("http://{address}/")).expect("provider URL"),
    );
    record.kind = UpstreamKind::GeminiApiKey;
    let router = websocket_test_router_with_signer(
        vec![record],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(RealtimeKeySignerFactory),
    )
    .await;
    let (proxy, task) = spawn_proxy_router(router).await;

    for _ in 0..3 {
        gemini_rejection_attempt(proxy, StatusCode::INTERNAL_SERVER_ERROR).await;
    }
    gemini_rejection_attempt(proxy, StatusCode::BAD_GATEWAY).await;
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 3);
    task.abort();
    provider_task.abort();
}

#[tokio::test]
async fn websocket_handshake_realtime_and_gemini_same_host_breakers_are_scoped_to_upstream() {
    for gemini in [false, true] {
        let (failing_address, failing_attempts, failing_task) =
            rejecting_provider(StatusCode::INTERNAL_SERVER_ERROR).await;
        let (healthy_address, healthy_attempts, healthy_task) = accepting_provider().await;
        let failing_url =
            Url::parse(&format!("http://{failing_address}/")).expect("failing provider URL");
        let healthy_url =
            Url::parse(&format!("http://{healthy_address}/")).expect("healthy provider URL");
        assert_same_websocket_host(&failing_url, &healthy_url);
        let mut failing = websocket_upstream(1, "failing-credential", failing_url);
        let mut healthy = websocket_upstream(2, "healthy-credential", healthy_url);
        assert_distinct_websocket_upstreams(&failing, &healthy);
        failing.kind = if gemini {
            UpstreamKind::GeminiApiKey
        } else {
            UpstreamKind::OpenaiApiKey
        };
        healthy.kind = failing.kind;
        let state = websocket_test_state(
            vec![failing],
            TerminalStrategy::FirstPick,
            DrainController::new(),
            Arc::new(RealtimeKeySignerFactory),
            Arc::new(FixtureKeyStore),
            vec!["*".to_owned()],
        )
        .await;
        let router = proxy_router(state.clone(), 30);
        let (proxy, task) = spawn_proxy_router(router).await;

        for _ in 0..3 {
            if gemini {
                gemini_rejection_attempt(proxy, StatusCode::INTERNAL_SERVER_ERROR).await;
            } else {
                openai_rejection_attempt(proxy, StatusCode::INTERNAL_SERVER_ERROR).await;
            }
        }
        assert_eq!(failing_attempts.load(std::sync::atomic::Ordering::SeqCst), 3);

        replace_websocket_upstreams(&state, vec![healthy]);
        let mut client = if gemini {
            let (client, response) = tokio::time::timeout(
                Duration::from_secs(5),
                connect_async(realtime_request(
                    proxy,
                    "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
                )),
            )
            .await
            .expect("healthy Gemini handshake response arrives")
            .expect("healthy Gemini handshake succeeds");
            assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
            client
        } else {
            let (client, response) = tokio::time::timeout(
                Duration::from_secs(5),
                connect_async(realtime_request(proxy, "/openai/v1/realtime?model=gpt-realtime")),
            )
            .await
            .expect("healthy OpenAI handshake response arrives")
            .expect("healthy OpenAI handshake succeeds");
            assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
            client
        };
        if gemini {
            client
                .send(UpstreamMessage::Text(
                    r#"{"setup":{"model":"models/gemini-live"}}"#.into(),
                ))
                .await
                .expect("healthy Gemini setup sends");
        }
        let ready = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await
            .expect("healthy provider connection arrives")
            .expect("healthy provider remains connected")
            .expect("healthy provider frame decodes");
        assert_eq!(ready, provider_ready_message());
        let _ = client.close(None).await;
        assert_eq!(
            healthy_attempts.load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        task.abort();
        failing_task.abort();
        healthy_task.abort();
    }
}

#[tokio::test]
async fn websocket_handshake_openai_provider_401_and_429_preserve_status() {
    for status in [StatusCode::UNAUTHORIZED, StatusCode::TOO_MANY_REQUESTS] {
        let (address, attempts, provider_task) = rejecting_provider(status).await;
        let mut record = websocket_upstream(
            1,
            "openai-rejecting-provider",
            Url::parse(&format!("http://{address}/")).expect("provider URL"),
        );
        record.kind = UpstreamKind::OpenaiApiKey;
        let router = websocket_test_router_with_signer(
            vec![record],
            TerminalStrategy::FirstPick,
            DrainController::new(),
            Arc::new(RealtimeKeySignerFactory),
        )
        .await;
        let (proxy, task) = spawn_proxy_router(router).await;

        for _ in 0..7 {
            let response = openai_rejection_attempt(proxy, status).await;
            if status == StatusCode::UNAUTHORIZED {
                let body = response.body().as_ref().expect("error body");
                let value: serde_json::Value =
                    serde_json::from_slice(body).expect("proxy error JSON");
                assert_ne!(value["error"]["code"], "authentication_error");
            }
        }
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 7);
        task.abort();
        provider_task.abort();
    }
}

#[tokio::test]
async fn websocket_handshake_gemini_provider_401_and_429_preserve_status() {
    for status in [StatusCode::UNAUTHORIZED, StatusCode::TOO_MANY_REQUESTS] {
        let (address, attempts, provider_task) = rejecting_provider(status).await;
        let mut record = websocket_upstream(
            1,
            "gemini-rejecting-provider",
            Url::parse(&format!("http://{address}/")).expect("provider URL"),
        );
        record.kind = UpstreamKind::GeminiApiKey;
        let router = websocket_test_router_with_signer(
            vec![record],
            TerminalStrategy::FirstPick,
            DrainController::new(),
            Arc::new(RealtimeKeySignerFactory),
        )
        .await;
        let (proxy, task) = spawn_proxy_router(router).await;

        for _ in 0..7 {
            gemini_rejection_attempt(proxy, status).await;
        }
        assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 7);
        task.abort();
        provider_task.abort();
    }
}

fn native_websocket_path(gemini: bool) -> &'static str {
    if gemini {
        "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
    } else {
        "/openai/v1/realtime?model=gpt-realtime"
    }
}

async fn native_websocket_observed_state(
    address: SocketAddr,
    gemini: bool,
    bus: Arc<cc_lb_control::InMemoryBus>,
    concurrent_limit: Option<i64>,
) -> ProxyState {
    let mut upstream = websocket_upstream(
        1,
        "native-provider",
        Url::parse(&format!("http://{address}/")).unwrap(),
    );
    upstream.kind = if gemini {
        UpstreamKind::GeminiApiKey
    } else {
        UpstreamKind::OpenaiApiKey
    };
    observed_websocket_state(upstream, Arc::new(RealtimeKeySignerFactory), bus, concurrent_limit)
        .await
}

async fn observed_websocket_state(
    upstream: UpstreamRecord,
    signer_factory: Arc<dyn ApiKeyAwareSignerFactory>,
    bus: Arc<cc_lb_control::InMemoryBus>,
    concurrent_limit: Option<i64>,
) -> ProxyState {
    let mut state = websocket_test_state(
        vec![upstream],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        signer_factory,
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    state.storage.initialize().await
        .expect("initialize the complete runtime SQLite schema");
    let lifecycle = Arc::try_unwrap(state.lifecycle)
        .unwrap_or_else(|_| panic!("private fixture lifecycle has one owner"));
    let mut lifecycle = lifecycle.with_event_bus(bus);
    if let Some(cap) = concurrent_limit {
        let view = state.dynamic_view.load();
        let principal_view = Arc::new(PrincipalView::for_tests(
            TEST_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            vec![cc_lb_storage_api::principal::Limit {
                kind: cc_lb_storage_api::principal::LimitKind::Concurrent,
                window_secs: 0,
                cap_micros: cap,
            }],
            HashMap::from([(
                TEST_PRINCIPAL.to_owned(),
                (
                    Some(Arc::new(RouterPipelineCache {
                        user_filters: Vec::new(),
                        terminal: TerminalStrategy::FirstPick,
                        instantiation_error: None,
                        provider_filters: None,
                    })),
                    DialectCache::Inherit,
                ),
            )]),
        ));
        state.dynamic_view.store(
            cc_lb_control::DynamicViewBuilder::from_view(&view)
                .principal_view(principal_view)
                .build(),
        );
        lifecycle = with_static_limit_subject(
            lifecycle,
            LimitEngine::new(
                Arc::new(KeyConcurrencyManager::new()),
                state.clock.clone(),
            ),
            TEST_PRINCIPAL.to_owned(),
            TEST_KEY.key_id.clone(),
            TEST_KEY.record.clone(),
        );
    }
    state.lifecycle = Arc::new(lifecycle);
    state
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_and_live_principal_concurrent_limit_rejects_without_second_provider_contact() {
    for (gemini, http_control) in [(false, true), (false, false), (true, false)] {
        let recorder = metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let metrics_handle = recorder.handle();
        let _metrics_guard = metrics::set_default_local_recorder(&recorder);
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let address = listener.local_addr().unwrap();
        let provider_listener = listener.clone();
        let provider = tokio::spawn(async move {
            let (stream, _) = provider_listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            if gemini {
                assert_eq!(
                    socket.next().await.unwrap().unwrap().to_text().unwrap(),
                    r#"{"setup":{"model":"models/gemini-live"}}"#,
                );
            }
            socket.send(provider_ready_message()).await.unwrap();
            while socket.next().await.is_some() {}
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let event_logger =
            cc_lb_event_pipeline::spawn_lifecycle_event_logger(bus.attach_lifecycle_writer(128));
        let state = native_websocket_observed_state(address, gemini, bus.clone(), Some(1)).await;
        let storage = state.storage.clone();
        let (audit_sink, audit_writer) =
            cc_lb_control::spawn_audit_writer(storage.clone(), 16);
        let audit_subscriber =
            cc_lb_event_pipeline::spawn_lifecycle_limit_rejection_audit_subscriber(
            bus.attach_lifecycle_limit_rejection_audit(128),
            Arc::new(audit_sink),
        );
        let (proxy, proxy_task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let (mut first, _) = connect_async(realtime_request(proxy, native_websocket_path(gemini)))
            .await
            .expect("first session is admitted");
        if gemini {
            first
                .send(UpstreamMessage::Text(
                    r#"{"setup":{"model":"models/gemini-live"}}"#.into(),
                ))
                .await
                .unwrap();
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), first.next())
                .await.unwrap().unwrap().unwrap(),
            provider_ready_message(),
        );
        if http_control {
            let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
            let response = reqwest::Client::new()
                .post(format!("http://{proxy}/openai/v1/responses"))
                .header("x-api-key", TEST_KEY.plaintext.as_str())
                .header("content-type", "application/json")
                .body(r#"{"model":"gpt-4.1","input":"concurrent admission control","max_output_tokens":100,"store":false}"#)
                .send()
                .await
                .expect("HTTP Responses control receives an admission response");
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            let body = response.bytes().await.expect("HTTP control rejection body");
            let value: serde_json::Value = serde_json::from_slice(&body)
                .expect("HTTP control rejection is JSON");
            assert!(value["error"].is_object());
        } else if gemini {
            let (mut second, response) =
                connect_async(realtime_request(proxy, native_websocket_path(true)))
                    .await
                    .expect("Live upgrades before model-bearing setup admission");
            assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
            second
                .send(UpstreamMessage::Text(
                    r#"{"setup":{"model":"models/gemini-live"}}"#.into(),
                ))
                .await
                .unwrap();
            let message = tokio::time::timeout(Duration::from_secs(5), second.next())
                .await.unwrap().unwrap().unwrap();
            let UpstreamMessage::Close(Some(close)) = message else {
                panic!("close frame expected, got {message:?}");
            };
            assert_eq!(u16::from(close.code), 1011);
            assert!(!close.reason.is_empty());
        } else {
            let error = connect_async(realtime_request(proxy, native_websocket_path(false)))
                .await
                .expect_err("second Realtime session is rejected before upgrade");
            let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
                panic!("OpenAI concurrent rejection must be HTTP");
            };
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
            let value: serde_json::Value =
                serde_json::from_slice(response.body().as_ref().unwrap()).unwrap();
            assert_eq!(value["error"]["type"], "rate_limit_error");
            assert_eq!(value["error"]["code"], "limit_rejected");
        }
        // A Live client is upgraded before its setup can be admitted.
        let rejected_status = if gemini { 101 } else { 429 };
        let mut observed = Vec::new();
        let rejected_id = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = events.recv().await.unwrap();
                let rejected = matches!(
                    event,
                    LifecycleEvent::RequestTerminated { client_status, .. }
                        if client_status == rejected_status
                );
                let event_id = event.event_id().clone();
                observed.push(event);
                if rejected {
                    break event_id;
                }
            }
        })
        .await
        .expect("denied session terminates");
        assert!(
            listener.accept().now_or_never().is_none(),
            "principal denial must happen before a second provider TCP connection",
        );
        first.close(None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), provider)
            .await.unwrap().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = events.recv().await.unwrap();
                let first_terminated = matches!(
                    event,
                    LifecycleEvent::RequestTerminated { .. }
                ) && event.event_id() != &rejected_id;
                observed.push(event);
                if first_terminated {
                    break;
                }
            }
        }).await.expect("admitted session terminates after client close");
        observed.extend(std::iter::from_fn(|| events.try_recv().ok()));
        let denied: Vec<_> = observed.iter()
            .filter(|event| event.event_id() == &rejected_id)
            .collect();
        assert_eq!(denied.iter().filter(|event| matches!(
            event,
            LifecycleEvent::LimitDecision {
                decision: cc_lb_lifecycle::LimitDecisionKind::Rejected { .. }, ..
            }
        )).count(), 1, "one principal denial publishes exactly one rejected decision");
        assert_eq!(denied.iter().filter(|event| matches!(
            event, LifecycleEvent::RequestTerminated { .. }
        )).count(), 1, "one denied session produces exactly one terminal event");
        assert!(!denied.iter().any(|event| matches!(
            event, LifecycleEvent::UpstreamAttempt { .. }
        )), "rejected admission never attempts a provider handshake");
        audit_subscriber.shutdown().await;
        event_logger.shutdown().await;
        tokio::time::timeout(Duration::from_secs(5), audit_writer)
            .await.unwrap().unwrap();
        let audits = storage.query_recent_audit(
            cc_lb_storage_api::AuditQueryScope::All,
            0,
            cc_lb_clock::unix_secs(std::time::SystemTime::now()).saturating_add(1),
            10,
            false,
        ).await.unwrap();
        assert_eq!(audits.len(), 1, "one principal rejection produces one durable audit row");
        assert_eq!(audits[0].request_id, rejected_id);
        assert_eq!(audits[0].principal_id, TEST_PRINCIPAL);
        assert_eq!(audits[0].api_key_id.as_deref(), Some(TEST_KEY.key_id.as_str()));
        assert_eq!(audits[0].status, 429);
        assert_eq!(audits[0].limit_violation.as_deref(), Some("Concurrent"));
        let rendered = metrics_handle.render();
        for metric in ["cclb_limit_hits_total", "cclb_concurrent_rejects_total"] {
            let samples: Vec<_> = rendered.lines()
                .filter(|line| line.starts_with(&format!("{metric}{{")))
                .filter(|line| line.contains(&format!("key_id=\"{}\"", TEST_KEY.key_id)))
                .collect();
            assert_eq!(samples.len(), 1, "{metric} has one key-attributed sample");
            assert_eq!(samples[0].split_whitespace().last(), Some("1"), "{metric} increments once");
        }
        let counter_sum = |metric: &str, labels: &[&str]| -> u64 {
            rendered.lines()
                .filter(|line| line.starts_with(&format!("{metric}{{")))
                .filter(|line| labels.iter().all(|label| line.contains(label)))
                .map(|line| line.split_whitespace().last().unwrap().parse::<u64>().unwrap())
                .sum()
        };
        assert_eq!(counter_sum(
            "cc_lb_request_decisions_total",
            &["stage=\"limit\"", "outcome=\"rejected\""],
        ), 1, "one denied request records one rejected limit decision");
        assert_eq!(counter_sum(
            "cc_lb_lifecycle_limit_rejection_audit_events_total",
            &["outcome=\"enqueued\""],
        ), 1, "one denied request enqueues one audit entry");
        assert_eq!(counter_sum(
            "cc_lb_lifecycle_limit_rejection_audit_events_total",
            &["outcome=\"dropped\""],
        ), 0, "the rejection audit is never dropped");
        proxy_task.abort();
    }
}

struct NativeResponseHeaders;

impl tokio_tungstenite::tungstenite::handshake::server::Callback for NativeResponseHeaders {
    fn on_request(
        self,
        request: &tokio_tungstenite::tungstenite::handshake::server::Request,
        mut response: tokio_tungstenite::tungstenite::handshake::server::Response,
    ) -> Result<
        tokio_tungstenite::tungstenite::handshake::server::Response,
        tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
    > {
        let request_id_header = if request.uri().path().starts_with("/ws/") {
            assert_eq!(request.headers()["x-goog-api-key"], "provider-test-credential");
            "x-goog-request-id"
        } else {
            assert_eq!(request.headers()["authorization"], "Bearer provider-test-credential");
            "x-request-id"
        };
        response.headers_mut().insert(
            request_id_header,
            HeaderValue::from_static("native-provider-request-id"),
        );
        Ok(response)
    }
}

#[tokio::test]
async fn realtime_and_live_publish_active_cumulative_usage_then_preserve_provider_close() {
    use cc_lb_request_log::RequestEventUpdate;
    use cc_lb_storage_api::RequestEventStreamFilters;

    for gemini in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (frame_tx, mut frame_rx) = tokio::sync::mpsc::channel::<UpstreamMessage>(1);
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket =
                tokio_tungstenite::accept_hdr_async(stream, NativeResponseHeaders)
                    .await.unwrap();
            if gemini {
                assert_eq!(
                    socket.next().await.unwrap().unwrap().to_text().unwrap(),
                    r#"{"setup":{"model":"models/gemini-live"}}"#,
                );
            }
            while let Some(frame) = frame_rx.recv().await {
                let closing = frame.is_close();
                socket.send(frame).await.unwrap();
                if closing {
                    return;
                }
            }
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut updates = bus.subscribe();
        let mut lifecycle_events = bus.subscribe_lifecycle();
        let state = native_websocket_observed_state(address, gemini, bus.clone(), None).await;
        let storage = state.storage.clone();
        let assembler = cc_lb_event_pipeline::spawn_request_event_assembler(
            bus.attach_lifecycle_assembler(128),
            storage.clone(),
            Some(bus),
            Arc::new(cc_lb_observability::NoopMetricsHook),
        );
        let (proxy, proxy_task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let (mut client, response) =
            connect_async(realtime_request(proxy, native_websocket_path(gemini)))
                .await.unwrap();
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        if gemini {
            client.send(UpstreamMessage::Text(
                r#"{"setup":{"model":"models/gemini-live"}}"#.into(),
            )).await.unwrap();
        }
        let event_id = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match updates.recv().await.unwrap() {
                    RequestEventUpdate::Partial(partial)
                        if partial.upstream_response_status == Some(101) => break partial.event_id,
                    RequestEventUpdate::Final(_) => panic!("session finalized before provider close"),
                    _ => {}
                }
            }
        }).await.expect("active dashboard sees the provider upgrade");
        let frames = if gemini {
            [
                r#"{"usageMetadata":{"promptTokenCount":10,"responseTokenCount":2,"thoughtsTokenCount":1,"cachedContentTokenCount":0,"toolUsePromptTokenCount":0}}"#,
                r#"{"usageMetadata":{"promptTokenCount":25,"responseTokenCount":5,"thoughtsTokenCount":2,"cachedContentTokenCount":5,"toolUsePromptTokenCount":9}}"#,
            ]
        } else {
            [
                r#"{"type":"response.done","response":{"id":"first","usage":{"input_tokens":10,"output_tokens":3}}}"#,
                r#"{"type":"response.done","response":{"id":"second","usage":{"input_tokens":10,"output_tokens":4}}}"#,
            ]
        };
        let mut observed_before_close = Vec::new();
        // Each Live report covers one turn, like OpenAI's `response.done`.
        let totals = if gemini { (30, 10) } else { (20, 7) };
        for (frame, input, output) in
            [(frames[0], 10, 3), (frames[1], totals.0, totals.1)]
        {
            frame_tx.send(UpstreamMessage::Text(frame.into())).await.unwrap();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(5), client.next())
                    .await.unwrap().unwrap().unwrap().to_text().unwrap(),
                frame,
            );
            if input == 10 {
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        match updates.recv().await.unwrap() {
                            RequestEventUpdate::Partial(partial)
                                if partial.event_id == event_id
                                    && partial.input_tokens == Some(input)
                                    && partial.output_tokens == Some(output) => {
                                        assert_eq!(partial.upstream_response_status, Some(101));
                                        if gemini {
                                            assert_eq!(partial.tool_use_prompt_tokens, Some(0));
                                            assert_eq!(partial.thinking_tokens, Some(1));
                                        }
                                        break;
                                    }
                            RequestEventUpdate::Final(_) => panic!("usage must be visible before close"),
                            _ => {}
                        }
                    }
                }).await.expect("dashboard receives first usage while session remains open");
            } else {
                // Later dashboard partials are intentionally throttled using std::Instant.
                // The consumer lifecycle stream still exposes the newest cumulative snapshot.
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        let event = lifecycle_events.recv().await.unwrap();
                        assert!(!matches!(event, LifecycleEvent::RequestTerminated { .. }));
                        let latest = matches!(
                            &event,
                            LifecycleEvent::UsageObserved { usage, .. }
                                if usage.input_tokens == input && usage.output_tokens == output
                        );
                        observed_before_close.push(event);
                        if latest {
                            break;
                        }
                    }
                }).await.expect("latest cumulative usage is published before provider close");
            }
        }
        if gemini {
            let completed = r#"{"serverContent":{"turnComplete":true}}"#;
            frame_tx.send(UpstreamMessage::Text(completed.into())).await.unwrap();
            assert_eq!(client.next().await.unwrap().unwrap().to_text().unwrap(), completed);
        }
        frame_tx.send(UpstreamMessage::Close(Some(
            tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away,
                reason: "provider maintenance".into(),
            },
        ))).await.unwrap();
        let UpstreamMessage::Close(Some(close)) =
            tokio::time::timeout(Duration::from_secs(5), client.next())
                .await.unwrap().unwrap().unwrap()
        else {
            panic!("native provider close frame must reach the client");
        };
        assert_eq!(u16::from(close.code), 1001);
        assert_eq!(close.reason.as_str(), "provider maintenance");
        let final_row = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let RequestEventUpdate::Final(final_update) = updates.recv().await.unwrap() {
                    assert_eq!(final_update.event.event_id.as_deref(), Some(event_id.as_str()));
                    break final_update.event;
                }
            }
        }).await.expect("closed session produces a durable final row");
        assert_eq!(
            (final_row.input_tokens, final_row.output_tokens),
            (Some(totals.0), Some(totals.1))
        );
        assert_eq!(final_row.status, 101);
        let mut response_started = 0;
        let mut usage_snapshots = Vec::new();
        let mut stream_completed = 0;
        let mut request_terminated = 0;
        observed_before_close.extend(std::iter::from_fn(|| lifecycle_events.try_recv().ok()));
        for event in observed_before_close {
            assert_eq!(event.event_id(), &event_id);
            match event {
                LifecycleEvent::UpstreamResponseStarted { status, .. } => {
                    assert_eq!(status, 101);
                    response_started += 1;
                }
                LifecycleEvent::UsageObserved { usage, .. } => {
                    usage_snapshots.push((usage.input_tokens, usage.output_tokens));
                }
                LifecycleEvent::StreamCompleted { result, .. } => {
                    assert!(result.is_ok(), "completed turns retain successful stream outcome");
                    stream_completed += 1;
                }
                LifecycleEvent::RequestTerminated { client_status, .. } => {
                    assert_eq!(client_status, 101);
                    request_terminated += 1;
                }
                _ => {}
            }
        }
        assert_eq!(response_started, 1, "the close must not re-emit the handshake");
        assert!(usage_snapshots.contains(&(10, 3)));
        assert_eq!(usage_snapshots.last(), Some(&totals));
        assert_eq!(stream_completed, 1, "one provider close completes the stream once");
        assert_eq!(request_terminated, 1, "one provider close terminates the request once");
        assembler.shutdown().await;
        let cursor = storage.current_request_event_cursor().await.unwrap();
        let rows = storage.query_request_events_between_cursors(
            0, cursor, 10, &RequestEventStreamFilters::default(),
        ).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1.event_id.as_deref(), Some(event_id.as_str()));
        assert_eq!(
            (rows[0].1.input_tokens, rows[0].1.output_tokens),
            (Some(totals.0), Some(totals.1))
        );
        let stored = &rows[0].1;
        assert_eq!(stored.status, 101);
        assert_eq!(
            stored.protocol,
            Some(cc_lb_request_log::RequestProtocol::Websocket)
        );
        let min_ttfb_ms = stored
            .bulkhead_wait_ms
            .unwrap_or(0)
            .saturating_add(stored.dns_ms.unwrap_or(0))
            .saturating_add(stored.connect_ms.unwrap_or(0));
        let upstream_ttfb_ms = stored
            .upstream_ttfb_ms
            .expect("realtime WebSocket records first-frame TTFB");
        let wait_ms = stored
            .response_body_wait_ms
            .expect("realtime WebSocket records the provider wait");
        assert!(wait_ms <= stored.upstream_body_ms.unwrap_or(0) as f64);
        assert!(
            upstream_ttfb_ms >= min_ttfb_ms,
            "expected upstream_ttfb_ms ({upstream_ttfb_ms}) >= connect+bulkhead ({min_ttfb_ms})"
        );
        if gemini {
            assert_eq!(stored.tool_use_prompt_tokens, Some(9));
            assert_eq!(stored.thinking_tokens, Some(3));
            assert_eq!(stored.cache_read_input_tokens, Some(5));
        }
        assert_eq!(stored.upstream_request_id.as_deref(), Some("native-provider-request-id"));
        assert_eq!(stored.upstream_stream_warning_type.as_deref(), Some("websocket_close"));
        assert_native_close_details(
            stored.upstream_stream_warning_message.as_deref()
                .expect("successful native close details are durable"),
            1001,
            "provider maintenance",
        );
        assert_eq!(stored.upstream_error_message, None, "completed turns do not become stream errors");
        assert_eq!(stored.upstream_body_error_h2_reason, None);
        assert_eq!(stored.upstream_http_version, None);
        assert_eq!(stored.upstream_body_error_io_kind, None);
        tokio::time::timeout(Duration::from_secs(5), provider)
            .await.unwrap().unwrap();
        proxy_task.abort();
    }
}
#[tokio::test]
async fn realtime_and_live_normal_downstream_close_after_completion_is_success() {
    use cc_lb_request_log::RequestEventUpdate;
    use cc_lb_storage_api::RequestEventStreamFilters;

    for gemini in [false, true] {
        let expected_output_tokens = if gemini { 4 } else { 3 };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket =
                tokio_tungstenite::accept_hdr_async(stream, NativeResponseHeaders)
                    .await.unwrap();
            if gemini {
                assert_eq!(
                    socket.next().await.unwrap().unwrap().to_text().unwrap(),
                    r#"{"setup":{"model":"models/gemini-live"}}"#,
                );
            }
            let completed = if gemini {
                r#"{"serverContent":{"modelTurn":{"parts":[{"text":"done"}]},"turnComplete":true},"usageMetadata":{"promptTokenCount":10,"responseTokenCount":3,"thoughtsTokenCount":1,"cachedContentTokenCount":0,"toolUsePromptTokenCount":0}}"#
            } else {
                r#"{"type":"response.done","response":{"id":"completed","usage":{"input_tokens":10,"output_tokens":3}}}"#
            };
            socket.send(UpstreamMessage::Text(completed.into())).await.unwrap();
            let UpstreamMessage::Close(Some(close)) =
                tokio::time::timeout(Duration::from_secs(5), socket.next())
                    .await.unwrap().unwrap().unwrap()
            else {
                panic!("normal downstream close must reach the provider");
            };
            assert_eq!(u16::from(close.code), 1000);
            assert_eq!(close.reason.as_str(), "client finished");
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut updates = bus.subscribe();
        let mut lifecycle_events = bus.subscribe_lifecycle();
        let state = native_websocket_observed_state(address, gemini, bus.clone(), Some(1)).await;
        let storage = state.storage.clone();
        let assembler = cc_lb_event_pipeline::spawn_request_event_assembler(
            bus.attach_lifecycle_assembler(128),
            storage.clone(),
            Some(bus),
            Arc::new(cc_lb_observability::NoopMetricsHook),
        );
        let (proxy, proxy_task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let (mut client, response) =
            connect_async(realtime_request(proxy, native_websocket_path(gemini)))
                .await.unwrap();
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        if gemini {
            client.send(UpstreamMessage::Text(
                r#"{"setup":{"model":"models/gemini-live"}}"#.into(),
            )).await.unwrap();
        }
        let event_id = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match updates.recv().await.unwrap() {
                    RequestEventUpdate::Partial(partial)
                        if partial.upstream_response_status == Some(101) => break partial.event_id,
                    RequestEventUpdate::Final(_) => panic!("session finalized before completion"),
                    _ => {}
                }
            }
        }).await.expect("active dashboard sees the provider upgrade");
        let completed = tokio::time::timeout(Duration::from_secs(5), client.next())
            .await.unwrap().unwrap().unwrap();
        assert!(completed.is_text());
        client.send(UpstreamMessage::Close(Some(
            tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal,
                reason: "client finished".into(),
            },
        ))).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), provider)
            .await.unwrap().unwrap();
        let final_row = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let RequestEventUpdate::Final(update) = updates.recv().await.unwrap() {
                    assert_eq!(update.event.event_id.as_deref(), Some(event_id.as_str()));
                    break update.event;
                }
            }
        }).await.expect("normal downstream close produces a durable final row");
        assert_eq!(final_row.status, 101);
        assert_eq!(final_row.error_code, None);
        assert_eq!(final_row.upstream_error_message, None);
        assert_eq!(
            (final_row.input_tokens, final_row.output_tokens),
            (Some(10), Some(expected_output_tokens)),
        );
        let mut reserved = 0;
        let mut stream_completed = 0;
        let mut request_terminated = 0;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = lifecycle_events.recv().await.unwrap();
                assert_eq!(event.event_id(), &event_id);
                match event {
                    LifecycleEvent::LimitDecision {
                        decision: cc_lb_lifecycle::LimitDecisionKind::Reserved { .. }, ..
                    } => reserved += 1,
                    LifecycleEvent::UpstreamStreamDiagnosticsObserved { diagnostics, .. } => {
                        assert_eq!(diagnostics.warning_type.as_deref(), Some("websocket_close"));
                        assert_native_close_details(
                            diagnostics.warning_message.as_deref().unwrap(),
                            1000,
                            "client finished",
                        );
                    }
                    LifecycleEvent::StreamCompleted { result, .. } => {
                        assert!(result.is_ok(), "completed downstream close is successful");
                        stream_completed += 1;
                    }
                    LifecycleEvent::RequestTerminated { reason, client_status, .. } => {
                        assert_eq!(reason, cc_lb_lifecycle::TerminationReason::Success);
                        assert_eq!(client_status, 101);
                        request_terminated += 1;
                        break;
                    }
                    _ => {}
                }
            }
        }).await.expect("successful lifecycle termination arrives");
        assert_eq!(reserved, 1, "one reservation is handed to the response lifecycle");
        assert_eq!(stream_completed, 1);
        assert_eq!(request_terminated, 1);
        assembler.shutdown().await;
        let cursor = storage.current_request_event_cursor().await.unwrap();
        let rows = storage.query_request_events_between_cursors(
            0, cursor, 10, &RequestEventStreamFilters::default(),
        ).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1.event_id.as_deref(), Some(event_id.as_str()));
        assert_eq!(rows[0].1.status, 101);
        assert_eq!(rows[0].1.error_code, None);
        assert_eq!(
            (rows[0].1.input_tokens, rows[0].1.output_tokens),
            (Some(10), Some(expected_output_tokens)),
        );
        assert_native_close_details(
            rows[0].1.upstream_stream_warning_message.as_deref().unwrap(),
            1000,
            "client finished",
        );
        proxy_task.abort();
    }
}

#[tokio::test]
async fn realtime_and_live_persist_native_close_details_and_request_id() {
    use cc_lb_request_log::RequestEventUpdate;
    use cc_lb_storage_api::RequestEventStreamFilters;

    for gemini in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket =
                tokio_tungstenite::accept_hdr_async(stream, NativeResponseHeaders)
                    .await.unwrap();
            if gemini {
                assert_eq!(
                    socket.next().await.unwrap().unwrap().to_text().unwrap(),
                    r#"{"setup":{"model":"models/gemini-live"}}"#,
                );
            }
            socket.send(UpstreamMessage::Close(Some(
                tokio_tungstenite::tungstenite::protocol::CloseFrame {
                    code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Policy,
                    reason: "provider policy changed".into(),
                },
            ))).await.unwrap();
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut updates = bus.subscribe();
        let mut events = bus.subscribe_lifecycle();
        let state = native_websocket_observed_state(address, gemini, bus.clone(), None).await;
        let storage = state.storage.clone();
        let assembler = cc_lb_event_pipeline::spawn_request_event_assembler(
            bus.attach_lifecycle_assembler(128),
            storage.clone(),
            Some(bus),
            Arc::new(cc_lb_observability::NoopMetricsHook),
        );
        let (proxy, proxy_task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let (mut client, response) =
            connect_async(realtime_request(proxy, native_websocket_path(gemini)))
                .await.unwrap();
        assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
        if gemini {
            client.send(UpstreamMessage::Text(
                r#"{"setup":{"model":"models/gemini-live"}}"#.into(),
            )).await.unwrap();
        }
        let UpstreamMessage::Close(Some(close)) =
            tokio::time::timeout(Duration::from_secs(5), client.next())
                .await.unwrap().unwrap().unwrap()
        else {
            panic!("provider policy close must reach the client unchanged");
        };
        assert_eq!(u16::from(close.code), 1008);
        assert_eq!(close.reason.as_str(), "provider policy changed");
        let row = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let RequestEventUpdate::Final(update) = updates.recv().await.unwrap() {
                    break update.event;
                }
            }
        }).await.expect("provider close finalizes the request");
        let recorded = row.upstream_error_message.as_deref()
            .expect("provider close details reach the final request row");
        assert_native_close_details(recorded, 1008, "provider policy changed");
        assert_eq!(row.status, 101, "upgraded sessions never invent an HTTP failure status");
        let mut request_terminated = 0;
        let mut errors = Vec::new();
        while let Ok(event) = events.try_recv() {
            assert_eq!(Some(event.event_id().as_str()), row.event_id.as_deref());
            match event {
                LifecycleEvent::StreamCompleted { result, .. } => {
                    errors.push(result.expect_err("policy close before completion remains a stream error"));
                }
                LifecycleEvent::RequestTerminated { client_status, .. } => {
                    assert_eq!(client_status, 101);
                    request_terminated += 1;
                }
                _ => {}
            }
        }
        assert_eq!(errors.len(), 1);
        assert_native_close_details(&errors[0].error_message, 1008, "provider policy changed");
        assert_eq!(recorded, errors[0].error_message, "the row preserves the observed stream error");
        assert_eq!(request_terminated, 1, "one policy close terminates the request once");
        assembler.shutdown().await;
        let cursor = storage.current_request_event_cursor().await.unwrap();
        let rows = storage.query_request_events_between_cursors(
            0, cursor, 10, &RequestEventStreamFilters::default(),
        ).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].1.event_id, row.event_id);
        assert_eq!(rows[0].1.upstream_error_message.as_deref(), Some(recorded));
        assert_eq!(rows[0].1.upstream_request_id.as_deref(), Some("native-provider-request-id"));
        assert_eq!(rows[0].1.upstream_http_version, None);
        assert_eq!(rows[0].1.upstream_body_error_io_kind, None);
        assert_eq!(rows[0].1.upstream_body_error_h2_reason, None);
        tokio::time::timeout(Duration::from_secs(5), provider)
            .await.unwrap().unwrap();
        proxy_task.abort();
    }
}

fn assert_native_close_details(message: &str, code: u16, reason: &str) {
    assert!(message.contains(&code.to_string()), "close code must remain observable");
    assert!(message.contains(reason), "close reason must remain observable");
    assert!(
        message.len() <= cc_lb_observability::ROUTING_REASON_MAX_BYTES,
        "close details must be bounded",
    );
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_and_live_handshakes_propagate_child_trace_without_replacing_signer_credentials() {
    use opentelemetry::trace::TracerProvider as _;
    use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider};
    use tracing_subscriber::prelude::*;
    use tracing::instrument::WithSubscriber as _;

    // Two live dispatchers make tracing-core register callsites against every subscriber,
    // rather than caching `never` from an untraced sibling's thread-local dispatcher.
    let _second_dispatcher = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());

    const TRACE_ID: &str = "0af7651916cd43dd8448eb211c80319c";
    const PARENT_ID: &str = "b7ad6b7169203331";
    for gemini in [false, true] {
        let exporter = InMemorySpanExporter::default();
        let tracer_provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        let subscriber = tracing_subscriber::registry().with(
            tracing_opentelemetry::layer()
                .with_tracer(tracer_provider.tracer("native-handshake-test")),
        );
        let dispatch = tracing::Dispatch::new(subscriber);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (capture_tx, capture_rx) = tokio::sync::oneshot::channel();
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_hdr_async(
                stream,
                HandshakeCapture { sender: Some(capture_tx) },
            ).await.unwrap();
            if gemini {
                assert_eq!(
                    socket.next().await.unwrap().unwrap().to_text().unwrap(),
                    r#"{"setup":{"model":"models/gemini-live"}}"#,
                );
            }
            socket.send(provider_ready_message()).await.unwrap();
            while socket.next().await.is_some() {}
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let state = native_websocket_observed_state(address, gemini, bus, None).await;
        let drain = state.drain_controller.clone();
        let router = proxy_router(state, 30).layer(middleware::from_fn(
            move |request: Request<Body>, next: Next| {
                async move {
                    next.run(request).await
                }.with_subscriber(dispatch.clone())
            },
        ));
        let (proxy, proxy_task) = spawn_proxy_router(router).await;
        let mut request = realtime_request(proxy, native_websocket_path(gemini));
        request.headers_mut().insert(
            "traceparent",
            HeaderValue::from_static("00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01"),
        );
        request.headers_mut().insert("tracestate", HeaderValue::from_static("vendor=value"));
        let (mut client, _) = connect_async(request).await.unwrap();
        if gemini {
            client.send(UpstreamMessage::Text(
                r#"{"setup":{"model":"models/gemini-live"}}"#.into(),
            )).await.unwrap();
        }
        let (_, headers) = tokio::time::timeout(Duration::from_secs(5), capture_rx)
            .await.unwrap().unwrap();
        if gemini {
            assert_eq!(headers["x-goog-api-key"], "provider-test-credential");
            assert!(!headers.contains_key("authorization"));
        } else {
            assert_eq!(headers["authorization"], "Bearer provider-test-credential");
        }
        let traceparent = headers["traceparent"].to_str().unwrap().to_owned();
        let parts: Vec<_> = traceparent.split('-').collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0], "00");
        assert_eq!(parts[1], TRACE_ID, "the provider remains on the caller's trace");
        assert_ne!(parts[2], PARENT_ID, "the handshake injects a local child, not the caller header");
        assert_ne!(parts[2], "0000000000000000");
        assert_eq!(parts[3], "01");
        assert_eq!(headers["tracestate"], "vendor=value", "the proxy child retains incoming trace state");
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), client.next())
                .await.unwrap().unwrap().unwrap(),
            provider_ready_message(),
        );
        client.close(None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), provider)
            .await.unwrap().unwrap();
        assert!(!drain.await_drained(Duration::from_secs(5)).await);
        tracer_provider.force_flush().unwrap();
        let spans = exporter.get_finished_spans().unwrap();
        let injected = spans.iter().find(|span|
            span.span_context.span_id().to_string() == parts[2]
        ).expect("provider traceparent identifies an actual exported local span");
        assert_eq!(injected.name.as_ref(), "proxy.realtime_stream");
        assert_eq!(injected.span_context.trace_id().to_string(), TRACE_ID);
        assert_eq!(injected.span_context.trace_state().get("vendor"), Some("value"));
        assert_ne!(injected.parent_span_id.to_string(), "0000000000000000");
        proxy_task.abort();
        tracer_provider.shutdown().unwrap();
    }
}

fn realtime_frame_only_fixture(gemini: bool, noop: bool) -> Vec<u8> {
    use cc_lb_plugin_wire::schema::{HookKind, ProviderFamily, WireSchema, pack_ret};
    use cc_lb_plugin_wire::v2::{self, TransformRealtimeFrameResult as Result};

    fn store(data: &mut String, offset: &mut u32, bytes: &[u8]) -> (u32, usize) {
        let start = *offset;
        let escaped: String = bytes.iter().map(|byte| format!("\\{byte:02x}")).collect();
        data.push_str(&format!("(data (i32.const {start}) \"{escaped}\")\n"));
        *offset += (bytes.len() as u32 + 15) & !15;
        (start, bytes.len())
    }

    fn matches_box(offset: usize, needle: (u32, usize)) -> String {
        format!(
            "(call $eq_box (i32.add (local.get $root) (i32.const {offset})) (i32.const {}) (i32.const {}))",
            needle.0, needle.1,
        )
    }

    let provider = if gemini { ProviderFamily::Gemini } else { ProviderFamily::Openai };
    let setup = if gemini {
        r#"{"setup":{"model":"models/gemini-live"}}"#
    } else {
        r#"{"type":"session.update"}"#
    };
    let setup_replacement = if gemini {
        r#"{"setup":{"model":"models/gemini-live"},"transformed":true}"#
    } else {
        r#"{"type":"session.update","transformed":true}"#
    };
    let mut data = String::new();
    let mut offset = 16;
    let mut identity_checks = String::new();
    for (field, expected) in [
        (std::mem::offset_of!(v2::ArchivedTransformRealtimeFrameRequest, upstream_identity.provider), provider.as_str()),
        (std::mem::offset_of!(v2::ArchivedTransformRealtimeFrameRequest, upstream_identity.credential_kind), if gemini { "gemini_api_key" } else { "openai_api_key" }),
        (std::mem::offset_of!(v2::ArchivedTransformRealtimeFrameRequest, upstream_identity.upstream_id), "00000000-0000-0000-0000-000000000001"),
        (std::mem::offset_of!(v2::ArchivedTransformRealtimeFrameRequest, upstream_identity.name), "frame-only-provider"),
        (std::mem::offset_of!(v2::ArchivedTransformRealtimeFrameRequest, request_method), "GET"),
        (std::mem::offset_of!(v2::ArchivedTransformRealtimeFrameRequest, request_path), if gemini { "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent" } else { "/v1/realtime" }),
        (std::mem::offset_of!(v2::ArchivedTransformRealtimeFrameRequest, canonical_model_id), if gemini { "gemini-live" } else { "gpt-realtime" }),
    ] {
        let needle = store(&mut data, &mut offset, expected.as_bytes());
        let check = matches_box(field, needle);
        identity_checks.push_str(&format!("(if (i32.eqz {check}) (then unreachable))\n"));
    }
    let mut branches = String::new();
    for (payload, direction, kind, result) in [
        (setup.as_bytes(), "setup", "json", Result::Replace { kind: "json".into(), payload: setup_replacement.as_bytes().into() }),
        (b"client-unchanged".as_slice(), "client_to_provider", "text", Result::Unchanged),
        (b"\0client-binary\xff".as_slice(), "client_to_provider", "binary", Result::Unchanged),
        (b"client-replace".as_slice(), "client_to_provider", "binary", Result::Replace { kind: "text".into(), payload: b"client-replaced".as_slice().into() }),
        (b"client-drop".as_slice(), "client_to_provider", "text", Result::Drop),
        (b"client-after-drop".as_slice(), "client_to_provider", "text", Result::Unchanged),
        (b"provider-unchanged".as_slice(), "provider_to_client", "text", Result::Unchanged),
        (b"\0provider-binary\xff".as_slice(), "provider_to_client", "binary", Result::Unchanged),
        (b"provider-replace".as_slice(), "provider_to_client", "text", Result::Replace { kind: "binary".into(), payload: b"\0provider-replaced\xff".as_slice().into() }),
        (b"provider-drop".as_slice(), "provider_to_client", "text", Result::Drop),
        (b"provider-after-drop".as_slice(), "provider_to_client", "text", Result::Unchanged),
    ] {
        let payload = store(&mut data, &mut offset, payload);
        let direction = store(&mut data, &mut offset, direction.as_bytes());
        let kind = store(&mut data, &mut offset, kind.as_bytes());
        let result = rkyv::to_bytes::<rkyv::rancor::Error>(&result).unwrap();
        let result = store(&mut data, &mut offset, &result);
        let payload_check = matches_box(std::mem::offset_of!(v2::ArchivedTransformRealtimeFrameRequest, payload), payload);
        let direction_check = matches_box(std::mem::offset_of!(v2::ArchivedTransformRealtimeFrameRequest, direction), direction);
        let kind_check = matches_box(std::mem::offset_of!(v2::ArchivedTransformRealtimeFrameRequest, kind), kind);
        branches.push_str(&format!(
            "(if {payload_check} (then {identity_checks}
                (if (i32.eqz {direction_check}) (then unreachable))
                (if (i32.eqz {kind_check}) (then unreachable))
                (return (i64.const {}))))\n",
            pack_ret(result.0, result.1 as u32),
        ));
    }
    // Admission's probe is not one of the transport cases above.
    let unchanged = rkyv::to_bytes::<rkyv::rancor::Error>(&Result::Unchanged).unwrap();
    let unchanged = store(&mut data, &mut offset, &unchanged);
    assert!(offset < 32768, "fixture output must not overlap guest input");
    let fingerprint: String = <v2::TransformRealtimeFrameRequest as WireSchema>::FINGERPRINT
        .iter().map(|byte| format!("\\{byte:02x}")).collect();
    let export = HookKind::TransformRealtimeFrame.qualified_export_name(provider);
    let metadata = serde_json::to_vec(&serde_json::json!({
        "name": "frame-only-loopback", "version": "1.0.0",
        "description": "provider-native relay frame transforms", "usage": "loopback tests",
        "hooks": {
            export.strip_prefix("cc_lb_").unwrap(): {
                "wire_version": 2, "mode": if noop { "noop" } else { "active" },
                "description": "transform native frames", "usage": "loopback tests"
            }
        }
    })).unwrap();
    let metadata: String = metadata.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let branches = if noop { "unreachable" } else { branches.as_str() };
    wat::parse_str(format!(r#"
        (module
            (@custom "cc_lb.schema.transform_realtime_frame.v2" "{fingerprint}")
            (@custom "cc_lb.plugin.v2" "{metadata}")
            (memory (export "memory") 1)
            {data}
            (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 32768)
            (func (export "cc_lb_free") (param i32 i32 i32))
            ;; ArchivedBox<str/[u8]> holds a relative pointer and a 32-bit length.
            (func $eq_box (param $field i32) (param $needle i32) (param $len i32) (result i32)
                (local $value i32) (local $index i32)
                (if (i32.ne (i32.load offset=4 (local.get $field)) (local.get $len))
                    (then (return (i32.const 0))))
                (local.set $value (i32.add (local.get $field) (i32.load (local.get $field))))
                (block $done
                    (loop $bytes
                        (br_if $done (i32.eq (local.get $index) (local.get $len)))
                        (if (i32.ne
                            (i32.load8_u (i32.add (local.get $value) (local.get $index)))
                            (i32.load8_u (i32.add (local.get $needle) (local.get $index))))
                            (then (return (i32.const 0))))
                        (local.set $index (i32.add (local.get $index) (i32.const 1)))
                        (br $bytes)))
                i32.const 1)
            (func (export "{export}") (param $ptr i32) (param $len i32) (result i64)
                (local $root i32)
                (local.set $root (i32.sub (i32.add (local.get $ptr) (local.get $len)) (i32.const {root_size})))
                {branches}
                i64.const {unchanged}))
    "#,
        root_size = std::mem::size_of::<v2::ArchivedTransformRealtimeFrameRequest>(),
        unchanged = pack_ret(unchanged.0, unchanged.1 as u32),
    )).expect("provider-qualified frame-only fixture")
}

#[tokio::test]
async fn realtime_and_live_frame_only_shape_transforms_setup_and_both_relay_directions() {
    use cc_lb_plugin_wire::schema::ProviderFamily;
    use cc_lb_runtime_wasmtime::{RuntimeSlotKey, WasmPluginWireDispatch};

    let runtime = WasmtimeRuntime::with_defaults().unwrap();
    for gemini in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let provider_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut provider = tokio_tungstenite::accept_async(stream).await.unwrap();
            let setup = provider.next().await.unwrap().unwrap();
            assert_eq!(setup.to_text().unwrap(), if gemini {
                r#"{"setup":{"model":"models/gemini-live"},"transformed":true}"#
            } else {
                r#"{"type":"session.update","transformed":true}"#
            });
            for expected in [
                UpstreamMessage::Ping(Bytes::from_static(b"client-drop")),
                UpstreamMessage::Pong(Bytes::from_static(b"client-drop")),
                UpstreamMessage::Text("client-unchanged".into()),
                UpstreamMessage::Binary(Bytes::from_static(b"\0client-binary\xff")),
                UpstreamMessage::Text("client-replaced".into()),
                UpstreamMessage::Text("client-after-drop".into()),
            ] {
                assert_eq!(provider.next().await.unwrap().unwrap(), expected);
            }
            for message in [
                UpstreamMessage::Ping(Bytes::from_static(b"provider-drop")),
                UpstreamMessage::Pong(Bytes::from_static(b"provider-drop")),
                UpstreamMessage::Text("provider-unchanged".into()),
                UpstreamMessage::Binary(Bytes::from_static(b"\0provider-binary\xff")),
                UpstreamMessage::Text("provider-replace".into()),
                UpstreamMessage::Text("provider-drop".into()),
                UpstreamMessage::Text("provider-after-drop".into()),
                UpstreamMessage::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                    code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Away,
                    reason: "provider-drop".into(),
                })),
            ] {
                provider.send(message).await.unwrap();
            }
        });
        let mut upstream = websocket_upstream(1, "frame-only-provider", Url::parse(&format!("http://{address}/")).unwrap());
        upstream.kind = if gemini { UpstreamKind::GeminiApiKey } else { UpstreamKind::OpenaiApiKey };
        let provider = if gemini { ProviderFamily::Gemini } else { ProviderFamily::Openai };
        let slot = runtime.register_shape(
            RuntimeSlotKey::new(
                TEST_PRINCIPAL,
                provider.as_str(),
                cc_lb_runtime_wasmtime::RuntimeSlotRole::Shape,
            ),
            "frame-only-loopback",
            &realtime_frame_only_fixture(gemini, false),
        ).expect("frame-only Shape admission");
        let dispatch = WasmPluginWireDispatch::from_slot(slot, runtime.config_arc())
            .for_provider(provider).expect("frame-only Shape must select the native provider");
        assert!(dispatch.shape_wire_version().is_none(), "no request-shape hook");
        let dialect: Arc<dyn cc_lb_upstream::UpstreamDialect> = Arc::new(
            crate::wasm_host::WasmtimeUpstreamDialect::new(Arc::new(dispatch))
                .with_upstream_identity(cc_lb_domain::UpstreamIdentity {
                    provider: upstream.kind.provider(),
                    credential_kind: upstream.kind.as_str().to_owned(),
                    upstream_id: upstream.id.to_string(),
                    name: upstream.name.clone(),
                    base_url: upstream.base_url.as_ref().map(ToString::to_string),
                    gemini_oauth_profile: None,
                    code_assist_project_id: None,
                })
                .with_native_request(cc_lb_engine::lifecycle::native_route_dialect(&upstream)),
        );
        let drain = DrainController::new();
        let state = websocket_test_state(
            vec![upstream], TerminalStrategy::FirstPick, drain.clone(),
            Arc::new(RealtimeKeySignerFactory), Arc::new(FixtureKeyStore), vec!["*".to_owned()],
        ).await;
        let view = state.dynamic_view.load();
        let principal_view = Arc::new(PrincipalView::for_tests(
            TEST_PRINCIPAL, true, vec!["*".to_owned()], Vec::new(),
            HashMap::from([(
                TEST_PRINCIPAL.to_owned(),
                (Some(Arc::new(RouterPipelineCache {
                    user_filters: Vec::new(), terminal: TerminalStrategy::FirstPick,
                    instantiation_error: None, provider_filters: None,
                })), DialectCache::PerUpstream(HashMap::from([(Uuid::from_u128(1), dialect)]))),
            )]),
        ));
        state.dynamic_view.store(cc_lb_control::DynamicViewBuilder::from_view(&view).principal_view(principal_view).build());
        let (proxy, proxy_task) = spawn_proxy_router(proxy_router(state, 30)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut client, response) = connect_async(realtime_request(proxy, native_websocket_path(gemini))).await.unwrap();
            assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
            for message in [
                UpstreamMessage::Text(if gemini {
                    r#"{"setup":{"model":"models/gemini-live"}}"#.into()
                } else {
                    r#"{"type":"session.update"}"#.into()
                }),
                UpstreamMessage::Ping(Bytes::from_static(b"client-drop")),
                UpstreamMessage::Pong(Bytes::from_static(b"client-drop")),
                UpstreamMessage::Text("client-unchanged".into()),
                UpstreamMessage::Binary(Bytes::from_static(b"\0client-binary\xff")),
                UpstreamMessage::Binary(Bytes::from_static(b"client-replace")),
                UpstreamMessage::Text("client-drop".into()),
                UpstreamMessage::Text("client-after-drop".into()),
            ] {
                client.send(message).await.unwrap();
            }
            let mut client_ping_replies = 0;
            for expected in [
                UpstreamMessage::Ping(Bytes::from_static(b"provider-drop")),
                UpstreamMessage::Pong(Bytes::from_static(b"provider-drop")),
                UpstreamMessage::Text("provider-unchanged".into()),
                UpstreamMessage::Binary(Bytes::from_static(b"\0provider-binary\xff")),
                UpstreamMessage::Binary(Bytes::from_static(b"\0provider-replaced\xff")),
                UpstreamMessage::Text("provider-after-drop".into()),
            ] {
                loop {
                    let message = client.next().await.unwrap().unwrap();
                    // Both WebSocket endpoints may acknowledge the relayed Ping.
                    if message == UpstreamMessage::Pong(Bytes::from_static(b"client-drop")) {
                        client_ping_replies += 1;
                        continue;
                    }
                    assert_eq!(message, expected);
                    break;
                }
            }
            assert!(client_ping_replies > 0, "client Ping must retain its payload");
            let UpstreamMessage::Close(Some(close)) = client.next().await.unwrap().unwrap() else {
                panic!("provider close must bypass the frame hook");
            };
            assert_eq!(u16::from(close.code), 1001);
            assert_eq!(close.reason.as_str(), "provider-drop");
            provider_task.await.unwrap();
        }).await.expect("bounded frame-transform exchange");
        assert!(!drain.await_drained(Duration::from_secs(5)).await);
        proxy_task.abort();
    }
}

#[tokio::test]
async fn realtime_and_live_noop_frame_only_shape_preserves_native_frames() {
    use cc_lb_plugin_wire::schema::ProviderFamily;
    use cc_lb_runtime_wasmtime::{RuntimeSlotKey, WasmPluginWireDispatch};

    let runtime = WasmtimeRuntime::with_defaults().unwrap();
    for gemini in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let provider_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut provider = tokio_tungstenite::accept_async(stream).await.unwrap();
            for expected in [
                UpstreamMessage::Text(if gemini {
                    r#"{"setup":{"model":"models/gemini-live"}}"#.into()
                } else {
                    r#"{"type":"session.update"}"#.into()
                }),
                UpstreamMessage::Text("client-drop".into()),
                UpstreamMessage::Binary(Bytes::from_static(b"client-replace")),
                UpstreamMessage::Binary(Bytes::from_static(b"\0client-binary\xff")),
            ] {
                assert_eq!(provider.next().await.unwrap().unwrap(), expected);
            }
            for message in [
                UpstreamMessage::Text("provider-drop".into()),
                UpstreamMessage::Text("provider-replace".into()),
                UpstreamMessage::Binary(Bytes::from_static(b"\0provider-binary\xff")),
                UpstreamMessage::Close(None),
            ] {
                provider.send(message).await.unwrap();
            }
        });
        let mut upstream = websocket_upstream(1, "frame-only-provider", Url::parse(&format!("http://{address}/")).unwrap());
        upstream.kind = if gemini { UpstreamKind::GeminiApiKey } else { UpstreamKind::OpenaiApiKey };
        let provider = if gemini { ProviderFamily::Gemini } else { ProviderFamily::Openai };
        let slot = runtime.register_shape(
            RuntimeSlotKey::new(
                TEST_PRINCIPAL,
                provider.as_str(),
                cc_lb_runtime_wasmtime::RuntimeSlotRole::Shape,
            ),
            "noop-frame-only-loopback",
            &realtime_frame_only_fixture(gemini, true),
        ).expect("noop frame-only Shape must admit without invoking its trapping export");
        let dispatch = WasmPluginWireDispatch::from_slot(slot, runtime.config_arc());
        assert!(dispatch.for_provider(provider).is_none(), "noop frame-only Shape falls back to the native dialect");
        let drain = DrainController::new();
        let state = websocket_test_state(
            vec![upstream], TerminalStrategy::FirstPick, drain.clone(),
            Arc::new(RealtimeKeySignerFactory), Arc::new(FixtureKeyStore), vec!["*".to_owned()],
        ).await;
        let view = state.dynamic_view.load();
        // A configured noop plugin resolves to no per-upstream dialect entries.
        let principal_view = Arc::new(PrincipalView::for_tests(
            TEST_PRINCIPAL, true, vec!["*".to_owned()], Vec::new(),
            HashMap::from([(
                TEST_PRINCIPAL.to_owned(),
                (Some(Arc::new(RouterPipelineCache {
                    user_filters: Vec::new(), terminal: TerminalStrategy::FirstPick,
                    instantiation_error: None, provider_filters: None,
                })), DialectCache::PerUpstream(HashMap::new())),
            )]),
        ));
        state.dynamic_view.store(cc_lb_control::DynamicViewBuilder::from_view(&view).principal_view(principal_view).build());
        let (proxy, proxy_task) = spawn_proxy_router(proxy_router(state, 30)).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            let (mut client, response) = connect_async(realtime_request(proxy, native_websocket_path(gemini))).await.unwrap();
            assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
            for message in [
                UpstreamMessage::Text(if gemini {
                    r#"{"setup":{"model":"models/gemini-live"}}"#.into()
                } else {
                    r#"{"type":"session.update"}"#.into()
                }),
                UpstreamMessage::Text("client-drop".into()),
                UpstreamMessage::Binary(Bytes::from_static(b"client-replace")),
                UpstreamMessage::Binary(Bytes::from_static(b"\0client-binary\xff")),
            ] {
                client.send(message).await.unwrap();
            }
            for expected in [
                UpstreamMessage::Text("provider-drop".into()),
                UpstreamMessage::Text("provider-replace".into()),
                UpstreamMessage::Binary(Bytes::from_static(b"\0provider-binary\xff")),
                UpstreamMessage::Close(None),
            ] {
                assert_eq!(client.next().await.unwrap().unwrap(), expected);
            }
            provider_task.await.unwrap();
        }).await.expect("bounded noop frame passthrough exchange");
        assert!(!drain.await_drained(Duration::from_secs(5)).await);
        proxy_task.abort();
    }
}

#[tokio::test]
async fn codex_backend_root_non_ws_unauthenticated_persists_request_event() {
    use cc_lb_request_log::RequestEventUpdate;
    use cc_lb_storage_api::RequestEventStreamFilters;

    let bus = Arc::new(cc_lb_control::InMemoryBus::new());
    let mut updates = bus.subscribe();
    let state = native_websocket_observed_state(
        "127.0.0.1:1".parse().unwrap(),
        false,
        bus.clone(),
        None,
    )
    .await;
    let storage = state.storage.clone();
    let assembler = cc_lb_event_pipeline::spawn_request_event_assembler(
        bus.attach_lifecycle_assembler(128),
        storage.clone(),
        Some(bus),
        Arc::new(cc_lb_observability::NoopMetricsHook),
    );
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let client = reqwest::Client::new();

    let unauth = client
        .post(format!("http://{proxy}/openai/backend-api/codex"))
        .send()
        .await
        .expect("unauthenticated non-WS request completes");
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
    let unauth_body: serde_json::Value = unauth.json().await.expect("JSON error body");
    assert!(unauth_body["error"].is_object(), "{unauth_body}");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let RequestEventUpdate::Final(_) = updates.recv().await.unwrap() {
                break;
            }
        }
    })
    .await
    .expect("unauthenticated non-WS rejection persists a final request event");

    let valid = client
        .get(format!("http://{proxy}/openai/backend-api/codex"))
        .header("x-api-key", TEST_KEY.plaintext.as_str())
        .send()
        .await
        .expect("authenticated non-WS request completes");
    assert_eq!(valid.status(), StatusCode::NOT_FOUND);
    let valid_body: serde_json::Value = valid.json().await.expect("JSON 404 body");
    assert_eq!(valid_body["error"]["type"], "operation_not_supported");

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let RequestEventUpdate::Final(_) = updates.recv().await.unwrap() {
                break;
            }
        }
    })
    .await
    .expect("authenticated non-WS 404 persists a final request event");

    assembler.shutdown().await;
    let cursor = storage.current_request_event_cursor().await.unwrap();
    let rows = storage
        .query_request_events_between_cursors(0, cursor, 10, &RequestEventStreamFilters::default())
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);

    let unauth_row = &rows[0].1;
    assert_eq!(unauth_row.status, 401);
    assert_eq!(
        unauth_row.error_code.as_deref(),
        Some("authentication_failed")
    );
    assert!(unauth_row.principal_id.is_none());
    assert!(unauth_row.key_id.is_none());
    assert!(unauth_row.upstream_id.is_none());

    let valid_row = &rows[1].1;
    assert_eq!(valid_row.status, 404);
    assert_eq!(
        valid_row.error_code.as_deref(),
        Some("operation_not_supported")
    );
    assert_eq!(valid_row.principal_id.as_deref(), Some(TEST_PRINCIPAL));
    assert_eq!(
        valid_row.key_id.as_deref(),
        Some(TEST_KEY.key_id.as_str())
    );
    assert!(valid_row.auth_ms.is_some());
    assert!(valid_row.upstream_id.is_none());

    task.abort();
}

#[tokio::test]
async fn realtime_websocket_active_relay_survives_drain_trigger_until_completion_or_force_close() {
    // Part 1: an already-relayed session survives `drain.trigger()` until provider finishes cleanly.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let provider_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ready_tx.send(());
        let msg = ws.next().await.unwrap().unwrap();
        assert_eq!(msg.to_text().unwrap(), "after-drain-client");
        ws.send(UpstreamMessage::Text("after-drain-provider".into()))
            .await
            .unwrap();
        ws.close(None).await.unwrap();
    });
    let drain = DrainController::new();
    let state = websocket_test_state(
        vec![websocket_upstream(
            1,
            "provider",
            Url::parse(&format!("http://{address}/")).unwrap(),
        )],
        TerminalStrategy::FirstPick,
        drain.clone(),
        Arc::new(WebSocketTestSignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let (mut client, _) =
        connect_async(realtime_request(proxy, "/openai/v1/realtime?model=gpt-realtime"))
            .await
            .unwrap();
    tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .unwrap()
        .unwrap();

    drain.trigger();
    assert_eq!(drain.in_flight(), 1);
    client
        .send(UpstreamMessage::Text("after-drain-client".into()))
        .await
        .unwrap();
    let reply = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(reply.to_text().unwrap(), "after-drain-provider");
    let _ = tokio::time::timeout(Duration::from_secs(5), client.next()).await;
    provider_task.await.unwrap();
    assert!(!drain.await_drained(Duration::from_secs(5)).await);
    task.abort();

    // Part 2: a stalled active relay survives `drain.trigger()` and closes on `mark_force_closed()`.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let provider_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _ = ready_tx.send(());
        while let Some(Ok(frame)) = ws.next().await {
            if frame.is_text() && ws.send(frame).await.is_err() {
                break;
            }
        }
    });
    let drain = DrainController::new();
    let state = websocket_test_state(
        vec![websocket_upstream(
            1,
            "provider",
            Url::parse(&format!("http://{address}/")).unwrap(),
        )],
        TerminalStrategy::FirstPick,
        drain.clone(),
        Arc::new(WebSocketTestSignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let (mut client, _) =
        connect_async(realtime_request(proxy, "/openai/v1/realtime?model=gpt-realtime"))
            .await
            .unwrap();
    tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .unwrap()
        .unwrap();

    drain.trigger();
    assert_eq!(drain.in_flight(), 1);
    client
        .send(UpstreamMessage::Text("still-alive".into()))
        .await
        .unwrap();
    let echoed = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(echoed.to_text().unwrap(), "still-alive");

    assert_eq!(drain.mark_force_closed(), 1);
    assert!(!drain.await_drained(Duration::from_secs(5)).await);
    let _ = tokio::time::timeout(Duration::from_secs(5), provider_task).await;
    task.abort();
}

#[tokio::test]
async fn realtime_websocket_pending_upgrade_cancels_on_drain_before_relay() {
    use std::sync::atomic::AtomicUsize;

    struct DrainOnRequest {
        drain: DrainController,
    }

    impl tokio_tungstenite::tungstenite::handshake::server::Callback for DrainOnRequest {
        fn on_request(
            self,
            _request: &tokio_tungstenite::tungstenite::handshake::server::Request,
            response: tokio_tungstenite::tungstenite::handshake::server::Response,
        ) -> Result<
            tokio_tungstenite::tungstenite::handshake::server::Response,
            tokio_tungstenite::tungstenite::handshake::server::ErrorResponse,
        > {
            self.drain.trigger();
            Ok(response)
        }
    }

    // Part 1 (OpenAI Realtime): drain triggers during upstream handshake -> 503 before upgrade.
    let openai_frames = Arc::new(AtomicUsize::new(0));
    let openai_frames_task = Arc::clone(&openai_frames);
    let drain_openai = DrainController::new();
    let drain_openai_cb = drain_openai.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws =
            tokio_tungstenite::accept_hdr_async(stream, DrainOnRequest { drain: drain_openai_cb })
                .await
                .unwrap();
        while let Some(Ok(frame)) = ws.next().await {
            if matches!(frame, UpstreamMessage::Text(_) | UpstreamMessage::Binary(_)) {
                openai_frames_task.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    let state = websocket_test_state(
        vec![websocket_upstream(
            1,
            "openai-provider",
            Url::parse(&format!("http://{address}/")).unwrap(),
        )],
        TerminalStrategy::FirstPick,
        drain_openai.clone(),
        Arc::new(RealtimeKeySignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let err = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(
            proxy,
            "/openai/v1/realtime?model=gpt-realtime",
        )),
    )
    .await
    .unwrap()
    .unwrap_err();
    let tokio_tungstenite::tungstenite::Error::Http(response) = err else {
        panic!("expected 503 draining HTTP rejection, got: {err:?}");
    };
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(openai_frames.load(Ordering::SeqCst), 0);
    assert!(!drain_openai.await_drained(Duration::from_secs(2)).await);
    let _ = tokio::time::timeout(Duration::from_secs(2), provider_task).await;
    task.abort();

    // Part 2 (Gemini Live): downstream upgraded before upstream dial; drain during provider
    // connect aborts before setup forwarding or entering relay_realtime_websocket.
    let gemini_frames = Arc::new(AtomicUsize::new(0));
    let gemini_frames_task = Arc::clone(&gemini_frames);
    let drain_gemini = DrainController::new();
    let drain_gemini_cb = drain_gemini.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws =
            tokio_tungstenite::accept_hdr_async(stream, DrainOnRequest { drain: drain_gemini_cb })
                .await
                .unwrap();
        while let Some(Ok(frame)) = ws.next().await {
            if matches!(frame, UpstreamMessage::Text(_) | UpstreamMessage::Binary(_)) {
                gemini_frames_task.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    let mut gemini_record = websocket_upstream(
        1,
        "gemini-provider",
        Url::parse(&format!("http://{address}/")).unwrap(),
    );
    gemini_record.kind = UpstreamKind::GeminiApiKey;
    let state = websocket_test_state(
        vec![gemini_record],
        TerminalStrategy::FirstPick,
        drain_gemini.clone(),
        Arc::new(RealtimeKeySignerFactory),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let (mut client, _) = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(
            proxy,
            "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
        )),
    )
    .await
    .unwrap()
    .unwrap();
    client
        .send(UpstreamMessage::Text(
            r#"{"setup":{"model":"models/gemini-2.5-flash"}}"#.into(),
        ))
        .await
        .unwrap();
    while let Some(Ok(frame)) = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .expect("downstream closes cleanly on drain")
    {
        assert!(
            !matches!(frame, UpstreamMessage::Text(_) | UpstreamMessage::Binary(_)),
            "drained Gemini Live upgrade must not relay frames: {frame:?}"
        );
        if matches!(frame, UpstreamMessage::Close(_)) {
            break;
        }
    }
    assert_eq!(gemini_frames.load(Ordering::SeqCst), 0);
    assert!(!drain_gemini.await_drained(Duration::from_secs(2)).await);
    let _ = tokio::time::timeout(Duration::from_secs(2), provider_task).await;
    task.abort();
}

#[tokio::test]
async fn realtime_websocket_prepare_observes_drain_for_openai_and_gemini() {
    #[derive(Clone)]
    struct BlockingPrepareSignerFactory {
        entered: Arc<tokio::sync::Notify>,
    }

    impl ApiKeyAwareSignerFactory for BlockingPrepareSignerFactory {
        fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
            Arc::new(self.clone())
        }
    }

    #[async_trait]
    impl SignerFactory for BlockingPrepareSignerFactory {
        async fn build(
            &self,
            _upstream: &cc_lb_domain::Upstream,
        ) -> Result<Arc<dyn Signer>, SignerError> {
            self.entered.notify_one();
            std::future::pending::<()>().await;
            unreachable!("pending signer build never completes")
        }
    }

    async fn attach_event_bus(
        mut state: ProxyState,
    ) -> (
        ProxyState,
        tokio::sync::broadcast::Receiver<cc_lb_lifecycle::LifecycleEvent>,
    ) {
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let events = bus.subscribe_lifecycle();
        let lifecycle = Arc::try_unwrap(state.lifecycle)
            .unwrap_or_else(|_| panic!("private fixture lifecycle must have one owner"));
        state.lifecycle = Arc::new(lifecycle.with_event_bus(bus));
        (state, events)
    }

    async fn assert_drain_terminated(
        events: &mut tokio::sync::broadcast::Receiver<cc_lb_lifecycle::LifecycleEvent>,
        expected_status: u16,
    ) {
        let terminated = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match events.recv().await {
                    Ok(cc_lb_lifecycle::LifecycleEvent::RequestTerminated {
                        reason,
                        client_status,
                        ..
                    }) => break (reason, client_status),
                    Ok(_) => continue,
                    Err(err) => panic!("expected RequestTerminated event, got {err:?}"),
                }
            }
        })
        .await
        .expect("RequestTerminated arrives promptly after drain");
        assert_eq!(terminated.1, expected_status);
        assert_eq!(
            terminated.0,
            cc_lb_lifecycle::TerminationReason::ErrorCode("drain_rejected".to_owned())
        );
    }

    // Part 1 (OpenAI Realtime): drain during prepare_realtime_websocket rejects HTTP upgrade with 503,
    // releases drain guard, and emits drain_rejected terminal event.
    let entered_openai = Arc::new(tokio::sync::Notify::new());
    let drain_openai = DrainController::new();
    let openai_record = websocket_upstream(
        1,
        "openai-provider",
        Url::parse("http://127.0.0.1:1/").unwrap(),
    );
    let state = websocket_test_state(
        vec![openai_record],
        TerminalStrategy::FirstPick,
        drain_openai.clone(),
        Arc::new(BlockingPrepareSignerFactory {
            entered: Arc::clone(&entered_openai),
        }),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let (state, mut openai_events) = attach_event_bus(state).await;
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let drain_trigger = drain_openai.clone();
    let trigger_task = tokio::spawn(async move {
        entered_openai.notified().await;
        drain_trigger.trigger();
    });
    let err = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(
            proxy,
            "/openai/v1/realtime?model=gpt-realtime",
        )),
    )
    .await
    .unwrap()
    .unwrap_err();
    trigger_task.await.unwrap();
    let tokio_tungstenite::tungstenite::Error::Http(response) = err else {
        panic!("expected 503 draining HTTP rejection, got: {err:?}");
    };
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(!drain_openai.await_drained(Duration::from_secs(2)).await);
    assert_drain_terminated(&mut openai_events, StatusCode::SERVICE_UNAVAILABLE.as_u16()).await;
    task.abort();

    // Part 2 (Gemini Live): drain during prepare_realtime_websocket after setup frame closes WS,
    // releases drain guard, and emits drain_rejected terminal event.
    let entered_gemini = Arc::new(tokio::sync::Notify::new());
    let drain_gemini = DrainController::new();
    let mut gemini_record = websocket_upstream(
        1,
        "gemini-provider",
        Url::parse("http://127.0.0.1:1/").unwrap(),
    );
    gemini_record.kind = UpstreamKind::GeminiApiKey;
    let state = websocket_test_state(
        vec![gemini_record],
        TerminalStrategy::FirstPick,
        drain_gemini.clone(),
        Arc::new(BlockingPrepareSignerFactory {
            entered: Arc::clone(&entered_gemini),
        }),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let (state, mut gemini_events) = attach_event_bus(state).await;
    let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let drain_trigger = drain_gemini.clone();
    let trigger_task = tokio::spawn(async move {
        entered_gemini.notified().await;
        drain_trigger.trigger();
    });
    let (mut client, _) = tokio::time::timeout(
        Duration::from_secs(5),
        connect_async(realtime_request(
            proxy,
            "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
        )),
    )
    .await
    .unwrap()
    .unwrap();
    client
        .send(UpstreamMessage::Text(
            r#"{"setup":{"model":"models/gemini-2.5-flash"}}"#.into(),
        ))
        .await
        .unwrap();
    trigger_task.await.unwrap();
    while let Some(Ok(frame)) = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .expect("downstream closes cleanly on prepare drain")
    {
        assert!(
            !matches!(frame, UpstreamMessage::Text(_) | UpstreamMessage::Binary(_)),
            "drained Gemini Live upgrade must not relay frames: {frame:?}"
        );
        if matches!(frame, UpstreamMessage::Close(_)) {
            break;
        }
    }
    assert!(!drain_gemini.await_drained(Duration::from_secs(2)).await);
    assert_drain_terminated(&mut gemini_events, StatusCode::SWITCHING_PROTOCOLS.as_u16()).await;
    task.abort();
}

#[tokio::test]
async fn realtime_websocket_handshake_401_refreshes_once_and_second_401_notifies() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

    #[derive(Clone)]
    struct RefreshRealtimeSigner {
        token: &'static str,
        on_unauth_calls: Arc<AtomicUsize>,
        on_retry_unauth_calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Signer for RefreshRealtimeSigner {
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
                    token: "rt-token-2",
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
            Ok(Arc::new(RefreshRealtimeSigner {
                token: "rt-token-1",
                on_unauth_calls: Arc::clone(&self.0),
                on_retry_unauth_calls: Arc::clone(&self.1),
            }))
        }
    }

    #[allow(clippy::result_large_err)]
    async fn spawn_rt_401_server(reject_second: bool) -> (SocketAddr, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let hits_conn = Arc::clone(&hits_srv);
                tokio::spawn(async move {
                    let _ = tokio_tungstenite::accept_hdr_async(
                        stream,
                        |req: &Request, res: Response| -> Result<Response, ErrorResponse> {
                            hits_conn.fetch_add(1, Ordering::SeqCst);
                            let auth = req
                                .headers()
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or_default();
                            if !reject_second && auth == "Bearer rt-token-2" {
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
                });
            }
        });
        (addr, hits, task)
    }

    let (addr_ok, hits_ok, srv_ok) = spawn_rt_401_server(false).await;
    let on_unauth_ok = Arc::new(AtomicUsize::new(0));
    let on_retry_ok = Arc::new(AtomicUsize::new(0));
    let up_ok = websocket_upstream(1, "rt-ok", Url::parse(&format!("http://{addr_ok}/")).unwrap());
    let state_ok = websocket_test_state(
        vec![up_ok],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(Factory(Arc::clone(&on_unauth_ok), Arc::clone(&on_retry_ok))),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let (proxy_ok, proxy_task_ok) = spawn_proxy_router(proxy_router(state_ok, 30)).await;
    let (_ws, _) = connect_async(realtime_request(proxy_ok, "/openai/v1/realtime?model=gpt-realtime"))
        .await
        .expect("realtime upgrade succeeds after 1 refresh retry");
    assert_eq!(hits_ok.load(Ordering::SeqCst), 2);
    assert_eq!(on_unauth_ok.load(Ordering::SeqCst), 1);
    assert_eq!(on_retry_ok.load(Ordering::SeqCst), 0);
    proxy_task_ok.abort();
    srv_ok.abort();

    let (addr_fail, hits_fail, srv_fail) = spawn_rt_401_server(true).await;
    let on_unauth_fail = Arc::new(AtomicUsize::new(0));
    let on_retry_fail = Arc::new(AtomicUsize::new(0));
    let up_fail = websocket_upstream(2, "rt-fail", Url::parse(&format!("http://{addr_fail}/")).unwrap());
    let state_fail = websocket_test_state(
        vec![up_fail],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(Factory(Arc::clone(&on_unauth_fail), Arc::clone(&on_retry_fail))),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let (proxy_fail, proxy_task_fail) = spawn_proxy_router(proxy_router(state_fail, 30)).await;
    let err = connect_async(realtime_request(proxy_fail, "/openai/v1/realtime?model=gpt-realtime"))
        .await
        .expect_err("second 401 fails closed");
    assert!(matches!(
        err,
        tokio_tungstenite::tungstenite::Error::Http(resp) if resp.status() == StatusCode::UNAUTHORIZED
    ));
    assert_eq!(hits_fail.load(Ordering::SeqCst), 2);
    assert_eq!(on_unauth_fail.load(Ordering::SeqCst), 1);
    assert_eq!(on_retry_fail.load(Ordering::SeqCst), 1);
    proxy_task_fail.abort();
    srv_fail.abort();
}

/// A Live request that carries only the given credentials.
fn live_request(
    proxy: SocketAddr,
    query: &str,
    headers: &[(&'static str, String)],
) -> http::Request<()> {
    let mut request = realtime_request(proxy, &format!("{}{query}", native_websocket_path(true)));
    request.headers_mut().remove("x-api-key");
    for (name, value) in headers {
        request
            .headers_mut()
            .append(*name, HeaderValue::from_str(value).unwrap());
    }
    request
}

#[derive(Clone, Default)]
struct LogBuffer(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn live_query_key_authenticates_and_stays_inside_the_proxy() {
    run_live_key_sessions().await;
}

#[tokio::test]
async fn live_query_key_never_reaches_logs() {
    use tracing_subscriber::layer::{Layer as _, SubscriberExt as _};

    // Tracing caches callsite interest process-wide. With a scoped subscriber,
    // another test thread can register a callsite as disabled first.
    const CHILD: &str = "CC_LB_LIVE_KEY_LOG_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let (_, module) = module_path!().split_once("::").expect("module in a crate");
        let output = std::process::Command::new(std::env::current_exe().expect("test executable"))
            .args([
                "--exact",
                &format!("{module}::live_query_key_never_reaches_logs"),
            ])
            .env(CHILD, "1")
            .output()
            .expect("spawn the log capture child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "log capture child failed: {}\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let logs = LogBuffer::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::registry().with(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
            .with_writer(move || writer.clone())
            .with_filter(
                tracing_subscriber::filter::Targets::new()
                    .with_target("cc_lb", tracing::Level::TRACE),
            ),
    );
    tracing::subscriber::set_global_default(subscriber).expect("install the child subscriber");
    run_live_key_sessions().await;

    let logs = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("cc_lb"), "the capture saw proxy logs");
    assert!(
        logs.contains("request_started"),
        "the capture saw the Live handshake"
    );
    assert!(!logs.contains(TEST_KEY.plaintext.as_str()) && !logs.contains("aux-secret"));
}

/// Live sessions that authenticate with each way of sending the key. Checks
/// what the provider and the lifecycle events receive.
async fn run_live_key_sessions() {
    let key = TEST_KEY.plaintext.as_str();
    let cases = [
        // The JavaScript SDK.
        (format!("?key={key}"), vec![], ""),
        (
            format!(
                "?alt=json&%6Bey={key}&access_token=aux-secret&%61uth_token=aux-secret&AUTH_TOKEN=aux-secret&auth_token=aux-secret"
            ),
            vec![],
            "?alt=json",
        ),
        // The same key twice names one credential.
        (
            format!("?key={key}"),
            vec![("x-goog-api-key", key.to_owned())],
            "",
        ),
        // The Python SDK.
        (
            String::new(),
            vec![("x-goog-api-key", key.to_owned())],
            "",
        ),
    ];
    for (query, headers, forwarded_query) in cases {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, handshake) = tokio::sync::oneshot::channel();
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_hdr_async(
                stream,
                HandshakeCapture {
                    sender: Some(sender),
                },
            )
            .await
            .unwrap();
            while socket.next().await.is_some_and(|frame| frame.is_ok()) {}
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let state = native_websocket_observed_state(address, true, bus, None).await;
        let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let (mut client, _) = connect_async(live_request(proxy, &query, &headers))
            .await
            .expect("the key authenticates");
        client
            .send(UpstreamMessage::Text(
                r#"{"setup":{"model":"models/gemini-live"}}"#.into(),
            ))
            .await
            .unwrap();
        let (uri, upstream_headers) = tokio::time::timeout(Duration::from_secs(5), handshake)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            uri.strip_prefix(native_websocket_path(true).strip_prefix("/gemini").unwrap()),
            Some(forwarded_query)
        );
        assert_eq!(
            upstream_headers["x-goog-api-key"],
            "provider-test-credential"
        );
        let upstream_headers = format!("{upstream_headers:?}");
        assert!(!upstream_headers.contains(key) && !upstream_headers.contains("aux-secret"));
        client.close(None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = events.recv().await.unwrap();
                let text = format!("{event:?}");
                assert!(!text.contains(key) && !text.contains("aux-secret"));
                if matches!(event, LifecycleEvent::RequestTerminated { .. }) {
                    break;
                }
            }
        })
        .await
        .expect("the session terminates");
        provider.await.unwrap();
        task.abort();
    }
}

#[tokio::test]
async fn live_ambiguous_or_invalid_query_keys_are_rejected_once() {
    let key = TEST_KEY.plaintext.as_str();
    let other = "cclb_other_key".to_owned();
    let cases = [
        (format!("?key={key}&key={other}"), vec![]),
        (format!("?key={other}&%6bey={key}"), vec![]),
        (
            format!("?key={other}"),
            vec![("x-goog-api-key", key.to_owned())],
        ),
        (format!("?key={other}"), vec![("x-api-key", key.to_owned())]),
        (
            format!("?key={key}"),
            vec![("authorization", format!("Bearer {other}"))],
        ),
        (format!("?key={other}"), vec![]),
        (format!("?key={key}%0A"), vec![]),
        ("?key=".to_owned(), vec![]),
        // Only `key` names a proxy credential.
        (format!("?access_token={key}"), vec![]),
        (format!("?api_key={key}"), vec![]),
        (String::new(), vec![]),
    ];
    for (query, headers) in cases {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let state =
            native_websocket_observed_state(listener.local_addr().unwrap(), true, bus, None).await;
        let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let error = connect_async(live_request(proxy, &query, &headers))
            .await
            .expect_err("the credentials must be rejected");
        let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
            panic!("HTTP auth rejection expected");
        };
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{query}");
        let body = String::from_utf8(response.body().clone().unwrap()).unwrap();
        assert!(!body.contains(key) && !body.contains(&other), "{body}");

        let events: Vec<_> = std::iter::from_fn(|| events.try_recv().ok()).collect();
        let count = |predicate: fn(&LifecycleEvent) -> bool| {
            events.iter().filter(|event| predicate(event)).count()
        };
        assert_eq!(
            count(|event| matches!(event, LifecycleEvent::AuthCompleted { result: Err(_), .. })),
            1
        );
        assert_eq!(
            count(|event| matches!(
                event,
                LifecycleEvent::RequestTerminated {
                    client_status: 401,
                    ..
                }
            )),
            1
        );
        assert!(listener.accept().now_or_never().is_none());
        task.abort();
    }
}

/// Records the request that a native routing filter sees.
#[derive(Default)]
struct RecordingFilter(Mutex<Vec<(Option<String>, HeaderMap)>>);

impl cc_lb_routing::FilterPlugin for RecordingFilter {
    fn filter(
        &self,
        ctx: &cc_lb_routing::RoutingContext,
        _principal: &cc_lb_domain::Principal,
        candidates: &[cc_lb_domain::UpstreamCandidate],
    ) -> Result<cc_lb_routing::FilterOutput, cc_lb_routing::FilterError> {
        self.0
            .lock()
            .unwrap()
            .push((ctx.query.clone(), ctx.downstream_headers.clone()));
        Ok(cc_lb_routing::FilterOutput {
            kept_upstream_ids: candidates
                .iter()
                .map(|candidate| candidate.upstream_id)
                .collect(),
            reason: "recorded".to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        })
    }

    fn plugin_id(&self) -> Uuid {
        Uuid::from_u128(0x11FE)
    }

    fn plugin_name(&self) -> &str {
        "recording-filter"
    }
}

#[tokio::test]
async fn live_client_credentials_never_reach_routing_filters() {
    let key = TEST_KEY.plaintext.as_str();
    let bearer = format!("Bearer {key}");
    let cases: Vec<(String, Vec<(&'static str, String)>)> = vec![
        (format!("?key={key}&alt=json"), vec![]),
        ("?alt=json".to_owned(), vec![("x-goog-api-key", key.to_owned())]),
        ("?alt=json".to_owned(), vec![("x-api-key", key.to_owned())]),
        ("?alt=json".to_owned(), vec![("authorization", bearer.clone())]),
        (
            format!("?key={key}&alt=json"),
            vec![
                ("x-goog-api-key", key.to_owned()),
                ("x-api-key", key.to_owned()),
                ("authorization", bearer),
                ("api-key", key.to_owned()),
                ("x-openai-actor-authorization", key.to_owned()),
            ],
        ),
    ];
    for (query, mut headers) in cases {
        headers.push(("x-client-note", "kept".to_owned()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, handshake) = tokio::sync::oneshot::channel();
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_hdr_async(
                stream,
                HandshakeCapture {
                    sender: Some(sender),
                },
            )
            .await
            .unwrap();
            while socket.next().await.is_some_and(|frame| frame.is_ok()) {}
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let state = native_websocket_observed_state(address, true, bus, None).await;
        let filter = Arc::new(RecordingFilter::default());
        let view = state.dynamic_view.load();
        let principals = PrincipalView::for_tests(
            TEST_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            HashMap::from([(
                TEST_PRINCIPAL.to_owned(),
                (
                    Some(Arc::new(RouterPipelineCache {
                        user_filters: vec![filter.clone()],
                        terminal: TerminalStrategy::FirstPick,
                        instantiation_error: None,
                        provider_filters: None,
                    })),
                    DialectCache::Inherit,
                ),
            )]),
        );
        state.dynamic_view.store(
            cc_lb_control::DynamicViewBuilder::from_view(&view)
                .principal_view(Arc::new(principals))
                .build(),
        );
        let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let (mut client, _) = connect_async(live_request(proxy, &query, &headers))
            .await
            .expect("the key authenticates");
        client
            .send(UpstreamMessage::Text(
                r#"{"setup":{"model":"models/gemini-live"}}"#.into(),
            ))
            .await
            .unwrap();
        let (_, upstream_headers) = tokio::time::timeout(Duration::from_secs(5), handshake)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            upstream_headers["x-goog-api-key"],
            "provider-test-credential"
        );

        let seen = std::mem::take(&mut *filter.0.lock().unwrap());
        assert!(!seen.is_empty(), "the filter ran");
        for (seen_query, seen_headers) in seen {
            assert_eq!(seen_query.as_deref(), Some("alt=json"));
            assert_eq!(seen_headers["x-client-note"], "kept");
            // Values, not `Debug`: a sensitive value is readable by a plugin.
            for (name, value) in &seen_headers {
                assert!(
                    !String::from_utf8_lossy(value.as_bytes()).contains(key),
                    "{name} reached a filter for {:?}",
                    headers.iter().map(|(name, _)| *name).collect::<Vec<_>>()
                );
            }
        }
        client.close(None).await.unwrap();
        provider.await.unwrap();
        task.abort();
    }
}

const MUSE_ASR: &str = "/muse/v1/asr/realtime";
const MUSE_VOICE: &str = "/muse/v1/voice/realtime";
/// Key that `LiveTestSignerFactory` signs with.
const MUSE_UPSTREAM_KEY: &str = "vertex-test-token";
const MUSE_CLIENT_KEY: &str = "LLM_1_test";

fn muse_upstream(address: SocketAddr, kind: UpstreamKind) -> UpstreamRecord {
    let mut upstream = websocket_upstream(
        1,
        "muse-provider",
        Url::parse(&format!("http://{address}/")).unwrap(),
    );
    upstream.kind = kind;
    upstream
}

async fn muse_state(
    upstream: UpstreamRecord,
    bus: Arc<cc_lb_control::InMemoryBus>,
    concurrent_limit: Option<i64>,
) -> ProxyState {
    observed_websocket_state(
        upstream,
        Arc::new(LiveTestSignerFactory {
            fail_name: None,
            attempts: Arc::default(),
            name: None,
        }),
        bus,
        concurrent_limit,
    )
    .await
}

fn muse_handshake(path: &str) -> UpstreamMessage {
    let mut body = if path == MUSE_ASR {
        serde_json::json!({
            "authorization": {"accessToken": format!("Bearer {MUSE_CLIENT_KEY}")},
            "audioEncoding": "PCM_24KHZ",
            "model": "muse-voice-transcribe-1.0",
        })
    } else {
        serde_json::json!({
            "authorization": {"access_token": MUSE_CLIENT_KEY},
            "model": "muse-realtime-voice-1.0",
            "session": {"delegation": {"type": "RESPONSES"}},
        })
    };
    body["message"] = serde_json::json!({"authorization": {"access_token": MUSE_CLIENT_KEY}});
    UpstreamMessage::Text(body.to_string().into())
}

fn muse_close(code: u16, reason: &'static str) -> UpstreamMessage {
    UpstreamMessage::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
        code: code.into(),
        reason: reason.into(),
    }))
}

async fn next_frame<S>(socket: &mut S) -> UpstreamMessage
where
    S: futures_util::Stream<
            Item = Result<UpstreamMessage, tokio_tungstenite::tungstenite::Error>,
        > + Unpin,
{
    tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .expect("frame arrives")
        .expect("socket is open")
        .expect("frame is valid")
}

fn assert_close(message: UpstreamMessage, code: u16, reason: &str) {
    let UpstreamMessage::Close(Some(close)) = message else {
        panic!("close frame expected, got {message:?}");
    };
    assert_eq!(u16::from(close.code), code);
    assert_eq!(close.reason.as_str(), reason);
}

async fn muse_http_rejection(request: http::Request<()>) -> (StatusCode, serde_json::Value) {
    let error = tokio::time::timeout(Duration::from_secs(5), connect_async(request))
        .await
        .expect("rejection arrives")
        .expect_err("request must not upgrade");
    let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
        panic!("HTTP rejection expected, got {error:?}");
    };
    let body = serde_json::from_slice(response.body().as_ref().expect("error body"))
        .expect("error body is JSON");
    (response.status(), body)
}

#[tokio::test]
async fn muse_sockets_reject_before_upgrade_without_contacting_the_provider() {
    for path in [MUSE_ASR, MUSE_VOICE] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        for (kind, authenticated, status, code) in [
            (UpstreamKind::MuseApiKey, false, 401, None),
            (
                UpstreamKind::MuseOauth,
                true,
                403,
                Some("muse_subscription_requires_muse_code"),
            ),
            (
                UpstreamKind::OpenaiApiKey,
                true,
                503,
                Some("route_no_upstream_after_filter"),
            ),
        ] {
            let bus = Arc::new(cc_lb_control::InMemoryBus::new());
            let state = muse_state(muse_upstream(address, kind), bus, None).await;
            let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
            let mut request = realtime_request(proxy, path);
            if !authenticated {
                request.headers_mut().remove("x-api-key");
            }
            let (actual, body) = muse_http_rejection(request).await;
            assert_eq!(actual.as_u16(), status, "{path}: {body}");
            assert!(body["error"]["message"].is_string(), "{path}: {body}");
            if let Some(code) = code {
                assert_eq!(body["error"]["code"], code, "{path}");
            }
            task.abort();
        }
        assert!(listener.accept().now_or_never().is_none());
    }
}

#[tokio::test]
async fn muse_sockets_replace_the_handshake_credential_and_relay_native_frames() {
    for path in [MUSE_ASR, MUSE_VOICE] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (handshake_tx, handshake_rx) = tokio::sync::oneshot::channel();
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_hdr_async(
                stream,
                HandshakeCapture {
                    sender: Some(handshake_tx),
                },
            )
            .await
            .unwrap();
            let first = next_frame(&mut socket).await;
            for _ in 0..2 {
                let frame = next_frame(&mut socket).await;
                socket.send(frame).await.unwrap();
            }
            socket
                .send(muse_close(1013, "rate limited"))
                .await
                .unwrap();
            first
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let state = muse_state(muse_upstream(address, UpstreamKind::MuseApiKey), bus, None).await;
        let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let mut request = realtime_request(proxy, &format!("{path}?sessionId=stream-1"));
        for (name, value) in [("user-agent", "caller/1"), ("cookie", "session=caller")] {
            request
                .headers_mut()
                .insert(name, HeaderValue::from_static(value));
        }
        let (mut client, _) = connect_async(request).await.expect("client upgrades");
        client.send(muse_handshake(path)).await.unwrap();
        for frame in [
            UpstreamMessage::Binary(Bytes::from_static(&[0, 1, 255])),
            UpstreamMessage::Text(r#"{"type":"endStream"}"#.into()),
        ] {
            client.send(frame.clone()).await.unwrap();
            assert_eq!(next_frame(&mut client).await, frame);
        }
        assert_close(next_frame(&mut client).await, 1013, "rate limited");

        let (target, headers) = handshake_rx.await.unwrap();
        assert_eq!(
            target,
            format!(
                "{}?sessionId=stream-1",
                path.strip_prefix("/muse").unwrap()
            )
        );
        for name in ["authorization", "x-api-key", "cookie", "traceparent"] {
            assert!(!headers.contains_key(name), "{path} must not send {name}");
        }
        assert_eq!(headers["user-agent"], "caller/1");

        let first = provider.await.unwrap();
        let first: serde_json::Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
        let expected = if path == MUSE_ASR {
            serde_json::json!({"accessToken": format!("Bearer {MUSE_UPSTREAM_KEY}")})
        } else {
            serde_json::json!({"access_token": MUSE_UPSTREAM_KEY})
        };
        assert_eq!(first["authorization"], expected);
        assert!(first["model"].is_string());
        assert!(!first.to_string().contains(MUSE_CLIENT_KEY));
        task.abort();
    }
}

#[tokio::test]
async fn muse_sockets_reject_invalid_first_frames_natively() {
    for path in [MUSE_ASR, MUSE_VOICE] {
        for first in [
            UpstreamMessage::Text("not json".into()),
            UpstreamMessage::Binary(Bytes::from_static(b"\0audio")),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let bus = Arc::new(cc_lb_control::InMemoryBus::new());
            let mut events = bus.subscribe_lifecycle();
            let state =
                muse_state(muse_upstream(address, UpstreamKind::MuseApiKey), bus, None).await;
            let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
            let (mut client, _) = connect_async(realtime_request(proxy, path)).await.unwrap();
            let sent_bytes = first.len() as u64;
            client.send(first).await.unwrap();
            // Audio already in flight must not reset the connection before the close.
            let _ = client
                .send(UpstreamMessage::Binary(Bytes::from_static(&[0; 4096])))
                .await;
            let error: serde_json::Value =
                serde_json::from_str(next_frame(&mut client).await.to_text().unwrap()).unwrap();
            assert_eq!(error["type"], "error");
            assert_close(next_frame(&mut client).await, 1008, "invalid_handshake");
            assert!(listener.accept().now_or_never().is_none());
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let LifecycleEvent::RequestTerminated {
                        client_status,
                        request_body_read_ms,
                        request_body_bytes,
                        proxy_setup_ms,
                        ..
                    } = events.recv().await.unwrap()
                    {
                        assert!(request_body_read_ms.is_some() && proxy_setup_ms.is_some());
                        assert_eq!(request_body_bytes, Some(sent_bytes));
                        break assert_eq!(client_status, 400);
                    }
                }
            })
            .await
            .expect("the rejected session terminates its request event");
            task.abort();
        }
    }
}

#[tokio::test]
async fn muse_second_authorization_closes_without_reaching_the_provider() {
    for path in [MUSE_ASR, MUSE_VOICE] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            next_frame(&mut socket).await;
            while let Some(Ok(message)) = socket.next().await {
                assert!(message.is_close(), "unexpected provider frame: {message:?}");
            }
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let state = muse_state(muse_upstream(address, UpstreamKind::MuseApiKey), bus, None).await;
        let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let (mut client, _) = connect_async(realtime_request(proxy, path)).await.unwrap();
        for _ in 0..2 {
            client.send(muse_handshake(path)).await.unwrap();
        }
        assert!(next_frame(&mut client).await.is_text());
        assert_close(
            next_frame(&mut client).await,
            1008,
            "authorization_not_allowed",
        );
        provider.await.unwrap();
        task.abort();
    }
}

#[tokio::test]
async fn muse_sockets_record_media_usage_on_the_request_event() {
    for (path, frames) in [
        (
            MUSE_ASR,
            vec![
                r#"{"sessionId":"stream-1"}"#,
                r#"{"type":"transcript","transcript":"hi","final":true,"audioProcessedMs":1500}"#,
                r#"{"type":"audioProgress","audioProcessedMs":2900}"#,
            ],
        ),
        (
            MUSE_VOICE,
            vec![
                r#"{"event_id":"1","type":"session.created","message":{"type":"session.created"}}"#,
                r#"{"event_id":"2","type":"conversation.delegation.created","message":{}}"#,
            ],
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let provider_frames = frames.clone();
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            next_frame(&mut socket).await;
            for frame in provider_frames {
                socket
                    .send(UpstreamMessage::Text(frame.into()))
                    .await
                    .unwrap();
            }
            socket.send(muse_close(1000, "done")).await.unwrap();
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let mut events = bus.subscribe_lifecycle();
        let state = muse_state(muse_upstream(address, UpstreamKind::MuseApiKey), bus, None).await;
        let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let (mut client, _) = connect_async(realtime_request(proxy, path)).await.unwrap();
        let handshake = muse_handshake(path);
        let sent_bytes = handshake.len() as u64;
        client.send(handshake).await.unwrap();
        for frame in frames {
            assert_eq!(next_frame(&mut client).await.to_text().unwrap(), frame);
        }
        assert_close(next_frame(&mut client).await, 1000, "done");

        let mut observed = Vec::new();
        let mut completed = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match events.recv().await.unwrap() {
                    LifecycleEvent::UsageObserved { usage, .. } => {
                        observed.push(usage.media_usage.expect("media usage is reported"));
                    }
                    LifecycleEvent::StreamCompleted { result, .. } => completed = result.is_ok(),
                    LifecycleEvent::RequestTerminated {
                        request_body_read_ms,
                        request_body_bytes,
                        ..
                    } => {
                        assert!(request_body_read_ms.is_some());
                        assert_eq!(request_body_bytes, Some(sent_bytes));
                        break;
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("the session terminates its request event");
        assert!(completed, "a normal provider close completes the stream");
        assert_eq!(observed.len(), 1, "settled units are published once");
        let media = &observed[0];
        if path == MUSE_ASR {
            assert_eq!(media.audio_seconds, Some(2.0));
            assert_eq!(media.session_seconds, None);
        } else {
            assert_eq!(media.audio_seconds, None);
            assert!(media.session_seconds.is_some());
            assert_eq!(media.delegated, Some(true));
        }
        provider.await.unwrap();
        task.abort();
    }
}

#[tokio::test]
async fn muse_concurrent_limit_rejects_the_second_session_with_1013() {
    for path in [MUSE_ASR, MUSE_VOICE] {
        let listener = Arc::new(TcpListener::bind("127.0.0.1:0").await.unwrap());
        let address = listener.local_addr().unwrap();
        let provider_listener = listener.clone();
        let provider = tokio::spawn(async move {
            let (stream, _) = provider_listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            next_frame(&mut socket).await;
            socket
                .send(UpstreamMessage::Text(r#"{"sessionId":"s"}"#.into()))
                .await
                .unwrap();
            while let Some(Ok(_)) = socket.next().await {}
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let state = muse_state(
            muse_upstream(address, UpstreamKind::MuseApiKey),
            bus,
            Some(1),
        )
        .await;
        let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let (mut first, _) = connect_async(realtime_request(proxy, path)).await.unwrap();
        first.send(muse_handshake(path)).await.unwrap();
        assert!(next_frame(&mut first).await.is_text());

        let (mut second, _) = connect_async(realtime_request(proxy, path)).await.unwrap();
        second.send(muse_handshake(path)).await.unwrap();
        let error = next_frame(&mut second).await;
        assert!(error.to_text().unwrap().contains("rate_limit_error"));
        assert_close(next_frame(&mut second).await, 1013, "limit_rejected");
        assert!(listener.accept().now_or_never().is_none());

        first.close(None).await.unwrap();
        provider.await.unwrap();
        task.abort();
    }
}

struct SetupRecordingDialect {
    native: Arc<dyn cc_lb_upstream::UpstreamDialect>,
    setups: Arc<Mutex<Vec<Bytes>>>,
}

impl cc_lb_upstream::UpstreamDialect for SetupRecordingDialect {
    fn shape(
        &self,
        context: &cc_lb_upstream::DialectShapeContext,
        upstream: &cc_lb_domain::Upstream,
        principal: &cc_lb_domain::Principal,
        builder: &mut cc_lb_upstream::ShapedRequestBuilder,
    ) -> Result<ShapedRequest, cc_lb_upstream::DialectError> {
        self.native.shape(context, upstream, principal, builder)
    }

    fn realtime_frame_transform_hook(
        &self,
    ) -> Option<&dyn cc_lb_upstream::RealtimeFrameTransformHook> {
        Some(self)
    }
}

impl cc_lb_upstream::RealtimeFrameTransformHook for SetupRecordingDialect {
    fn transform_realtime_frame(
        &self,
        request: cc_lb_upstream::TransformRealtimeFrameRequest,
    ) -> Result<
        cc_lb_upstream::TransformRealtimeFrameResult,
        cc_lb_upstream::ResponseTransformError,
    > {
        if request.direction == cc_lb_upstream::RealtimeFrameDirection::Setup {
            self.setups.lock().unwrap().push(request.payload);
        }
        Ok(cc_lb_upstream::TransformRealtimeFrameResult::Unchanged)
    }
}

#[tokio::test]
async fn muse_frame_plugins_never_see_a_credential() {
    for path in [MUSE_ASR, MUSE_VOICE] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let provider = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let first = next_frame(&mut socket).await;
            socket.send(muse_close(1000, "done")).await.unwrap();
            first
        });
        let upstream = muse_upstream(address, UpstreamKind::MuseApiKey);
        let setups = Arc::new(Mutex::new(Vec::new()));
        let dialect: Arc<dyn cc_lb_upstream::UpstreamDialect> = Arc::new(SetupRecordingDialect {
            native: cc_lb_engine::lifecycle::native_route_dialect(&upstream),
            setups: setups.clone(),
        });
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let state = muse_state(upstream, bus, None).await;
        let view = state.dynamic_view.load();
        let principal_view = Arc::new(PrincipalView::for_tests(
            TEST_PRINCIPAL,
            true,
            vec!["*".to_owned()],
            Vec::new(),
            HashMap::from([(
                TEST_PRINCIPAL.to_owned(),
                (
                    Some(Arc::new(RouterPipelineCache {
                        user_filters: Vec::new(),
                        terminal: TerminalStrategy::FirstPick,
                        instantiation_error: None,
                        provider_filters: None,
                    })),
                    DialectCache::PerUpstream(HashMap::from([(Uuid::from_u128(1), dialect)])),
                ),
            )]),
        ));
        state.dynamic_view.store(
            cc_lb_control::DynamicViewBuilder::from_view(&view)
                .principal_view(principal_view)
                .build(),
        );
        let (proxy, task) = spawn_proxy_router(proxy_router(state, 30)).await;
        let (mut client, _) = connect_async(realtime_request(proxy, path)).await.unwrap();
        client.send(muse_handshake(path)).await.unwrap();
        assert_close(next_frame(&mut client).await, 1000, "done");

        let first = provider.await.unwrap();
        assert!(first.to_text().unwrap().contains(MUSE_UPSTREAM_KEY));
        let setups = setups.lock().unwrap();
        assert_eq!(setups.len(), 1);
        let seen: serde_json::Value = serde_json::from_slice(&setups[0]).unwrap();
        assert!(!seen.to_string().contains(MUSE_CLIENT_KEY));
        assert!(seen["model"].is_string());
        assert!(seen.get("authorization").is_none());
        task.abort();
    }
}

/// Removes the fixture's `*` allowlist, which counts as a restriction.
fn allow_any_model(state: &ProxyState) {
    let view = state.dynamic_view.load();
    let principal_view = Arc::new(PrincipalView::for_tests(
        TEST_PRINCIPAL,
        true,
        Vec::new(),
        Vec::new(),
        HashMap::from([(
            TEST_PRINCIPAL.to_owned(),
            (
                Some(Arc::new(RouterPipelineCache {
                    user_filters: Vec::new(),
                    terminal: TerminalStrategy::FirstPick,
                    instantiation_error: None,
                    provider_filters: None,
                })),
                DialectCache::Inherit,
            ),
        )]),
    ));
    state.dynamic_view.store(
        cc_lb_control::DynamicViewBuilder::from_view(&view)
            .principal_view(principal_view)
            .build(),
    );
}

#[tokio::test]
async fn public_transcription_session_records_model_and_audio_seconds() {
    use cc_lb_request_log::RequestEventUpdate;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (query_tx, query_rx) = tokio::sync::oneshot::channel();
    let provider = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut query_tx = Some(query_tx);
        #[allow(clippy::result_large_err)]
        let mut socket = tokio_tungstenite::accept_hdr_async(
            stream,
            |request: &tokio_tungstenite::tungstenite::handshake::server::Request, response| {
                let _ = query_tx.take().unwrap().send(request.uri().to_string());
                Ok(response)
            },
        )
        .await
        .unwrap();
        socket
            .send(UpstreamMessage::Text(
                r#"{"type":"session.created","session":{"type":"transcription","id":"sess_1","audio":{"input":{"transcription":null}}}}"#.into(),
            ))
            .await
            .unwrap();
        assert!(socket.next().await.unwrap().unwrap().is_text());
        for frame in [
            r#"{"type":"session.updated","session":{"type":"transcription","audio":{"input":{"transcription":{"model":"gpt-live-transcribe"}}}}}"#,
            r#"{"type":"input_audio_buffer.committed","item_id":"a"}"#,
            r#"{"type":"conversation.item.input_audio_transcription.completed","item_id":"a","transcript":"hi","usage":{"type":"duration","seconds":4}}"#,
        ] {
            socket.send(UpstreamMessage::Text(frame.into())).await.unwrap();
        }
        while let Some(Ok(message)) = socket.next().await {
            if message.is_close() {
                break;
            }
        }
    });
    let bus = Arc::new(cc_lb_control::InMemoryBus::new());
    let mut updates = bus.subscribe();
    let state = native_websocket_observed_state(address, false, bus.clone(), None).await;
    allow_any_model(&state);
    let assembler = cc_lb_event_pipeline::spawn_request_event_assembler(
        bus.attach_lifecycle_assembler(128),
        state.storage.clone(),
        Some(bus),
        Arc::new(cc_lb_observability::NoopMetricsHook),
    );
    let (proxy, proxy_task) = spawn_proxy_router(proxy_router(state, 30)).await;

    for refused in [
        "/openai/v1/realtime?intent=quicksilver",
        "/openai/v1/realtime?intent=transcription&intent=quicksilver",
    ] {
        let error = connect_async(realtime_request(proxy, refused)).await.unwrap_err();
        assert!(error.to_string().contains("400"), "{refused}: {error}");
    }

    let path = "/openai/v1/realtime?intent=transcription";
    let (mut client, _) = connect_async(realtime_request(proxy, path)).await.unwrap();
    assert_eq!(query_rx.await.unwrap(), "/v1/realtime?intent=transcription");
    client
        .send(UpstreamMessage::Text(r#"{"type":"session.update"}"#.into()))
        .await
        .unwrap();
    loop {
        let message = client.next().await.unwrap().unwrap().into_text().unwrap();
        if message.contains("transcription.completed") {
            break;
        }
    }
    client
        .send(UpstreamMessage::Close(Some(
            tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Normal,
                reason: "done".into(),
            },
        )))
        .await
        .unwrap();
    let row = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let RequestEventUpdate::Final(update) = updates.recv().await.unwrap()
                && update.event.status == 101
            {
                break update.event;
            }
        }
    })
    .await
    .expect("the session is recorded");
    assert_eq!(row.model.as_deref(), Some("gpt-live-transcribe"));
    assert_eq!(row.error_code, None);
    assert_eq!(row.media_usage.unwrap().audio_seconds, Some(4.0));
    provider.await.unwrap();
    assembler.shutdown().await;
    proxy_task.abort();
}

#[tokio::test]
async fn public_transcription_avoids_subscriptions_unless_enabled() {
    let mut upstream = websocket_upstream(
        1,
        "subscription",
        Url::parse("http://127.0.0.1:1/").unwrap(),
    );
    upstream.kind = UpstreamKind::OpenaiOauth;
    let bus = Arc::new(cc_lb_control::InMemoryBus::new());
    let state =
        observed_websocket_state(upstream, Arc::new(RealtimeKeySignerFactory), bus, None).await;
    allow_any_model(&state);
    let (proxy, proxy_task) = spawn_proxy_router(proxy_router(state, 30)).await;
    let error = connect_async(realtime_request(
        proxy,
        "/openai/v1/realtime?intent=transcription",
    ))
    .await
    .unwrap_err();
    assert!(error.to_string().contains("503"), "{error}");
    proxy_task.abort();
}

/// Refuses to sign for the first `failures` upstreams it is asked for, when the
/// signer is built or when it signs.
#[derive(Clone)]
struct FailingFirstSigners {
    failures: usize,
    on_build: bool,
    asked: Arc<Mutex<Vec<String>>>,
    fail: bool,
}

impl FailingFirstSigners {
    fn new(failures: usize, on_build: bool) -> Self {
        Self {
            failures,
            on_build,
            asked: Arc::default(),
            fail: false,
        }
    }
}

impl ApiKeyAwareSignerFactory for FailingFirstSigners {
    fn with_router_choice(&self, name: String) -> Arc<dyn SignerFactory> {
        let mut asked = self.asked.lock().unwrap();
        asked.push(name);
        Arc::new(Self {
            fail: asked.len() <= self.failures,
            ..self.clone()
        })
    }
}

#[async_trait]
impl SignerFactory for FailingFirstSigners {
    async fn build(
        &self,
        _upstream: &cc_lb_domain::Upstream,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        if self.fail && self.on_build {
            return Err(SignerError::ExpiredToken {
                reason: "scripted refresh failure".to_owned(),
            });
        }
        Ok(Arc::new(LiveTestSigner { fail: self.fail }))
    }
}

/// Routes with the built-in subscription preference, which leaves one upstream.
fn prefer_subscriptions(state: &ProxyState) {
    use cc_lb_engine::builtin_filters::subscription_preference::SubscriptionPreferenceFilter;

    let view = state.dynamic_view.load();
    let principal_view = Arc::new(PrincipalView::for_tests(
        TEST_PRINCIPAL,
        true,
        Vec::new(),
        Vec::new(),
        HashMap::from([(
            TEST_PRINCIPAL.to_owned(),
            (
                Some(Arc::new(RouterPipelineCache {
                    user_filters: vec![Arc::new(SubscriptionPreferenceFilter::with_clock(
                        state.clock.clone(),
                    ))],
                    terminal: TerminalStrategy::FirstPick,
                    instantiation_error: None,
                    provider_filters: None,
                })),
                DialectCache::Inherit,
            ),
        )]),
    ));
    state.dynamic_view.store(
        cc_lb_control::DynamicViewBuilder::from_view(&view)
            .principal_view(principal_view)
            .build(),
    );
}

fn openai_upstream(id: u128, name: &str, kind: UpstreamKind) -> UpstreamRecord {
    UpstreamRecord {
        kind,
        credential_mode: kind.default_credential_mode(),
        ..websocket_upstream(id, name, Url::parse("http://127.0.0.1:1/").unwrap())
    }
}

#[tokio::test]
async fn realtime_handshake_opens_on_the_next_account_when_the_first_cannot_sign() {
    for on_build in [false, true] {
        let (provider, connections, provider_task) = accepting_provider().await;
        let signers = FailingFirstSigners::new(1, on_build);
        let mut state = websocket_test_state(
            vec![
                openai_upstream(1, "sub-1", UpstreamKind::OpenaiOauth),
                openai_upstream(2, "sub-2", UpstreamKind::OpenaiOauth),
            ],
            TerminalStrategy::FirstPick,
            DrainController::new(),
            Arc::new(signers.clone()),
            Arc::new(FixtureKeyStore),
            Vec::new(),
        )
        .await;
        prefer_subscriptions(&state);
        state.lifecycle = Arc::new(Lifecycle::new_with_dynamic_view(
            Arc::new(BuiltinAuthn::new(
                Arc::new(KeyStore::new(Arc::new(FixtureKeyStore))),
                state.clock.clone(),
            )),
            state.dynamic_view.clone(),
            make_default_dispatcher(50),
            LifecycleConfig {
                openai_realtime_origin: Url::parse(&format!("http://{provider}/")).unwrap(),
                ..LifecycleConfig::default()
            },
            state.clock.clone(),
        ));
        let (proxy, proxy_task) = spawn_proxy_router(proxy_router(state, 30)).await;

        let (mut client, _) = tokio::time::timeout(
            Duration::from_secs(5),
            connect_async(realtime_request(
                proxy,
                "/openai/v1/realtime?model=gpt-realtime",
            )),
        )
        .await
        .expect("the handshake ends")
        .expect("the second account serves the session");

        assert_eq!(next_frame(&mut client).await, provider_ready_message());
        assert_eq!(connections.load(Ordering::SeqCst), 1);
        let asked = signers.asked.lock().unwrap().clone();
        assert_eq!(asked.len(), 2, "{asked:?}");
        assert_ne!(asked[0], asked[1]);
        proxy_task.abort();
        provider_task.abort();
    }
}

#[tokio::test]
async fn realtime_session_moves_only_to_an_upstream_that_may_serve_it() {
    const LIVE_PATH: &str = "/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent";
    const LIVE_SETUP: &str = r#"{"setup":{"model":"projects/project-123/locations/us-central1/publishers/google/models/gemini-live"}}"#;

    struct Case {
        name: &'static str,
        upstreams: Vec<UpstreamRecord>,
        failures: usize,
        path: &'static str,
        query: Option<&'static str>,
        codex_backend: bool,
        /// Upstreams asked to sign, in total.
        asked: usize,
        /// The upstream asked first, when the case fixes it.
        first: Option<&'static str>,
        opens: bool,
    }

    let subscription = |id| openai_upstream(id, &format!("sub-{id}"), UpstreamKind::OpenaiOauth);
    let api_key = |id| openai_upstream(id, &format!("key-{id}"), UpstreamKind::OpenaiApiKey);
    let vertex = |id, project: &str| UpstreamRecord {
        vertex_credential_type: Some(cc_lb_domain::VertexCredentialType::ServiceAccount),
        ..vertex_live_upstream(
            id,
            &format!("vertex-{id}"),
            "http://vertex.local/",
            UpstreamKind::VertexCredential,
            cc_lb_domain::VertexTarget::Regional {
                project_id: project.into(),
                location: "us-central1".into(),
            },
        )
    };
    let realtime = |name, upstreams, failures, asked, opens| Case {
        name,
        upstreams,
        failures,
        path: "/v1/realtime",
        query: Some("model=gpt-realtime"),
        codex_backend: false,
        asked,
        first: None,
        opens,
    };
    let cases = || {
        [
            realtime(
                "the third account signs",
                vec![subscription(1), subscription(2), subscription(3)],
                2,
                3,
                true,
            ),
            realtime(
                "three accounts are the limit",
                vec![
                    subscription(1),
                    subscription(2),
                    subscription(3),
                    subscription(4),
                ],
                4,
                3,
                false,
            ),
            realtime("no other account", vec![subscription(1)], 1, 1, false),
            Case {
                query: Some("call_id=rtc_bound"),
                first: Some("sub-2"),
                ..realtime(
                    "a call stays on its account",
                    vec![subscription(1), subscription(2)],
                    1,
                    1,
                    false,
                )
            },
            Case {
                codex_backend: true,
                first: Some("sub-1"),
                ..realtime(
                    "a Codex session needs a subscription",
                    vec![subscription(1), api_key(2)],
                    1,
                    1,
                    false,
                )
            },
            Case {
                query: Some("intent=transcription"),
                first: Some("key-1"),
                ..realtime(
                    "a public transcription needs an API key",
                    vec![api_key(1), subscription(2)],
                    1,
                    1,
                    false,
                )
            },
            Case {
                path: LIVE_PATH,
                query: None,
                first: Some("vertex-1"),
                ..realtime(
                    "a full resource name stays in its project",
                    vec![vertex(1, "project-123"), vertex(2, "project-456")],
                    1,
                    1,
                    false,
                )
            },
        ]
    };

    for on_build in [false, true] {
        for case in cases() {
            let dir = tempfile::TempDir::new().unwrap();
            let signers = FailingFirstSigners::new(case.failures, on_build);
            let state = websocket_test_state_with_affinity_store(
                case.upstreams,
                TerminalStrategy::FirstPick,
                DrainController::new(),
                Arc::new(signers.clone()),
                Arc::new(FixtureKeyStore),
                Vec::new(),
                Some(format!(
                    "sqlite://{}",
                    dir.path().join("affinity.sqlite").display()
                )),
            )
            .await;
            prefer_subscriptions(&state);
            if case.query == Some("call_id=rtc_bound") {
                use sha2::Digest as _;
                let now = cc_lb_clock::unix_secs(state.clock.now());
                state
                    .storage
                    .bind_upstream_affinities(
                        &[cc_lb_storage_api::UpstreamAffinityBinding {
                            key: cc_lb_storage_api::UpstreamAffinityKey {
                                principal_id: TEST_PRINCIPAL.to_owned(),
                                provider: "openai".to_owned(),
                                kind: cc_lb_storage_api::UpstreamAffinityKind::OpenaiRealtimeCall,
                                value_sha256: sha2::Sha256::digest(b"rtc_bound").into(),
                            },
                            upstream_id: Uuid::from_u128(2),
                            owner_epoch: 0,
                            observed_at_unix_secs: now,
                            expires_at_unix_secs: Some(now + 3_600),
                        }],
                        now,
                        3_600,
                    )
                    .await
                    .expect("bind the call");
            }
            let live = case.path == LIVE_PATH;
            let request = websocket_request("127.0.0.1:1".parse().unwrap());
            let auth = state
                .lifecycle
                .authenticate(request.headers())
                .await
                .expect("fixture authentication");

            let outcome = state
                .lifecycle
                .prepare_realtime_websocket(
                    &auth,
                    state.lifecycle.begin_realtime_websocket(&auth, case.path),
                    if live {
                        RealtimeWebSocketKind::Gemini
                    } else {
                        RealtimeWebSocketKind::Openai
                    },
                    request.headers(),
                    RealtimeWebSocketTarget {
                        path: case.path,
                        query: case.query,
                        model: (case.query == Some("model=gpt-realtime")).then_some("gpt-realtime"),
                        codex_backend: case.codex_backend,
                    },
                    Bytes::from_static(if live { LIVE_SETUP.as_bytes() } else { b"" }),
                )
                .await;

            let name = case.name;
            let asked = signers.asked.lock().unwrap().clone();
            assert_eq!(asked.len(), case.asked, "{name}: {asked:?}");
            let distinct: std::collections::HashSet<_> = asked.iter().collect();
            assert_eq!(distinct.len(), asked.len(), "{name}: {asked:?}");
            if let Some(first) = case.first {
                assert_eq!(asked[0], first, "{name}");
            }
            match outcome {
                Ok(_) => assert!(case.opens, "{name}"),
                Err(error) => {
                    assert!(!case.opens, "{name}: {error:?}");
                    assert_eq!(
                        (error.status, error.code),
                        (502, "upstream_signing_failed"),
                        "{name}"
                    );
                }
            }
        }
    }
}
