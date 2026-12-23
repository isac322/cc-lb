use super::*;
use std::sync::atomic::AtomicBool;

const MODEL: &str = "gemini-transcribe-live-1";
const DEVELOPER_PATH: &str =
    "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
const VERTEX_PATH: &str =
    "/gemini/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent";
const VERTEX_BETA_PATH: &str =
    "/gemini/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent";

/// Records the location of every signed handshake.
#[derive(Clone, Default)]
struct LocationSigners(Arc<Mutex<Vec<String>>>);

impl ApiKeyAwareSignerFactory for LocationSigners {
    fn with_router_choice(&self, _name: String) -> Arc<dyn SignerFactory> {
        Arc::new(self.clone())
    }
}

struct LocationSigner;

#[async_trait]
impl Signer for LocationSigner {
    async fn sign(
        &self,
        shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        Ok(SignedRequest::from_shaped(shaped, capability))
    }

    async fn on_unauthorized(&self, _error: &UpstreamError) -> RetryDecision {
        RetryDecision::Refresh {
            new_signer: Arc::new(Self),
        }
    }
}

#[async_trait]
impl SignerFactory for LocationSigners {
    async fn build(
        &self,
        _upstream: &cc_lb_domain::Upstream,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        self.0.lock().unwrap().push("primary-only".to_owned());
        Ok(Arc::new(LocationSigner))
    }

    async fn build_for_vertex_location(
        &self,
        _upstream: &cc_lb_domain::Upstream,
        location: &str,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        self.0.lock().unwrap().push(location.to_owned());
        if location == "us" {
            work(STAGE_WORK);
        }
        Ok(Arc::new(LocationSigner))
    }
}

type ProviderSocket =
    tokio_tungstenite::WebSocketStream<tokio_rustls::server::TlsStream<tokio::net::TcpStream>>;

/// Speaks the TLS that Vertex Live requires on a loopback socket.
struct LiveProvider {
    listener: TcpListener,
    tls: tokio_rustls::TlsAcceptor,
}

impl LiveProvider {
    async fn bind() -> Self {
        Self {
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
            tls: loopback_tls::acceptor(),
        }
    }

    fn base_url(&self) -> Url {
        Url::parse(&format!("https://{}/", self.listener.local_addr().unwrap())).unwrap()
    }

    async fn tls_stream(&self) -> tokio_rustls::server::TlsStream<tokio::net::TcpStream> {
        let (stream, _) = tokio::time::timeout(Duration::from_secs(5), self.listener.accept())
            .await
            .expect("the proxy dials the provider")
            .unwrap();
        self.tls.accept(stream).await.unwrap()
    }

    /// Accepts one connection and returns it with the location in its setup.
    async fn accept(&self) -> (ProviderSocket, String, UpstreamMessage) {
        let (socket, location, setup, _) = self.accept_with_headers().await;
        (socket, location, setup)
    }

    /// Accepts one connection without reading its setup.
    async fn accept_socket(&self) -> (ProviderSocket, HeaderMap) {
        let mut headers = HeaderMap::new();
        #[allow(clippy::result_large_err)]
        let capture = |request: &ServerHandshakeRequest, response: ServerHandshakeResponse| {
            headers.clone_from(request.headers());
            Ok::<_, ServerHandshakeErrorResponse>(response)
        };
        let socket = tokio_tungstenite::accept_hdr_async(self.tls_stream().await, capture)
            .await
            .unwrap();
        (socket, headers)
    }

    async fn accept_with_headers(&self) -> (ProviderSocket, String, UpstreamMessage, HeaderMap) {
        let (mut socket, headers) = self.accept_socket().await;
        let setup = next(&mut socket).await;
        let value: Value = serde_json::from_slice(&setup.clone().into_data()).unwrap();
        let model = value["setup"]["model"].as_str().unwrap();
        if model == format!("models/{MODEL}") {
            return (socket, String::new(), setup, headers);
        }
        let location = model
            .strip_prefix("projects/project-123/locations/")
            .and_then(|rest| rest.strip_suffix(&format!("/publishers/google/models/{MODEL}")))
            .unwrap_or_else(|| panic!("unexpected setup model {model}"))
            .to_owned();
        (socket, location, setup, headers)
    }

    /// Answers one handshake with an HTTP error instead of an upgrade.
    async fn refuse(&self, status: &str) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut stream = self.tls_stream().await;
        let mut request = [0; 4096];
        let _ = stream.read(&mut request).await.unwrap();
        let response =
            format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        stream.write_all(response.as_bytes()).await.unwrap();
        stream.shutdown().await.unwrap();
    }

    fn assert_no_pending_connection(&self) {
        assert!(
            self.listener.accept().now_or_never().is_none(),
            "the session must not contact another location"
        );
    }
}

async fn next<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>) -> UpstreamMessage
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .expect("a frame arrives")
        .expect("the socket is open")
        .expect("the frame is valid")
}

async fn next_close<S>(socket: &mut tokio_tungstenite::WebSocketStream<S>) -> (u16, String)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    match next(socket).await {
        UpstreamMessage::Close(Some(close)) => (close.code.into(), close.reason.to_string()),
        other => panic!("close frame expected, got {other:?}"),
    }
}

fn rejection(location: &str) -> String {
    let mut reason = format!(
        "Publisher model `projects/project-123/locations/{location}/publishers/google/models/{MODEL}` was not found or is not available"
    );
    reason.truncate(123);
    reason
}

fn close(code: u16, reason: &str) -> UpstreamMessage {
    UpstreamMessage::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
        code: code.into(),
        reason: reason.to_owned().into(),
    }))
}

fn setup_complete() -> UpstreamMessage {
    UpstreamMessage::Binary(Bytes::from_static(br#"{"setupComplete":{}}"#))
}

fn setup() -> UpstreamMessage {
    UpstreamMessage::Text(format!(r#"{{"setup":{{"model":"models/{MODEL}"}}}}"#).into())
}

fn upstream(base_url: Url, fallbacks: &[&str]) -> UpstreamRecord {
    let mut record = websocket_upstream(1, "vertex-live", base_url);
    record.kind = UpstreamKind::VertexCredential;
    record.vertex = Some(cc_lb_domain::VertexUpstreamConfig {
        target: cc_lb_domain::VertexTarget::Regional {
            project_id: "project-123".into(),
            location: "global".into(),
        },
        api_version: cc_lb_domain::VertexApiVersion::V1Beta1,
        fallback_locations: fallbacks.iter().map(|name| Box::from(*name)).collect(),
    });
    record
}

struct LiveProxy {
    address: SocketAddr,
    task: JoinHandle<()>,
    signers: LocationSigners,
    drain: DrainController,
    events: tokio::sync::broadcast::Receiver<LifecycleEvent>,
}

impl Drop for LiveProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type ClientSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl LiveProxy {
    async fn start(record: UpstreamRecord, adjust: impl FnOnce(&mut ProxyState)) -> Self {
        Self::start_with(record, |lifecycle| lifecycle, adjust).await
    }

    async fn start_with(
        record: UpstreamRecord,
        configure: impl FnOnce(Lifecycle) -> Lifecycle,
        adjust: impl FnOnce(&mut ProxyState),
    ) -> Self {
        Self::start_full(vec![record], Arc::new(FixtureKeyStore), configure, adjust).await
    }

    async fn start_full(
        records: Vec<UpstreamRecord>,
        keys: Arc<dyn ManagedKeyStore>,
        configure: impl FnOnce(Lifecycle) -> Lifecycle,
        adjust: impl FnOnce(&mut ProxyState),
    ) -> Self {
        let signers = LocationSigners::default();
        let drain = DrainController::new();
        let mut state = websocket_test_state(
            records,
            TerminalStrategy::FirstPick,
            drain.clone(),
            Arc::new(signers.clone()),
            keys,
            vec!["*".to_owned()],
        )
        .await;
        let bus = Arc::new(cc_lb_control::InMemoryBus::new());
        let events = bus.subscribe_lifecycle();
        let lifecycle = Arc::try_unwrap(state.lifecycle)
            .unwrap_or_else(|_| panic!("private fixture lifecycle has one owner"));
        state.lifecycle = Arc::new(configure(lifecycle).with_event_bus(bus));
        // One permit proves that a move releases the previous connection.
        state.websocket_bulkhead_config = BulkheadRuntimeConfig {
            max_conns_per_upstream: 1,
            semaphore_permits: 1,
            acquire_timeout: Duration::from_secs(1),
        };
        adjust(&mut state);
        let (address, task) = spawn_proxy_router(proxy_router(state, 30)).await;
        Self {
            address,
            task,
            signers,
            drain,
            events,
        }
    }

    async fn connect(&self) -> ClientSocket {
        self.connect_at(DEVELOPER_PATH).await
    }

    async fn connect_at(&self, path: &str) -> ClientSocket {
        connect_async(self.request(path)).await.unwrap().0
    }

    fn request(&self, path: &str) -> http::Request<()> {
        let mut request = websocket_request(self.address);
        *request.uri_mut() = format!("ws://{}{path}", self.address).parse().unwrap();
        request
    }

    fn signed_locations(&self) -> Vec<String> {
        self.signers.0.lock().unwrap().clone()
    }

    /// Attempts and the regional flag of each announced route, in order.
    async fn finished_events(&mut self) -> (Vec<u32>, Vec<bool>) {
        let mut attempts = Vec::new();
        let mut regional = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match self.events.recv().await.unwrap() {
                    LifecycleEvent::UpstreamAttempt { attempt_num, .. } => {
                        attempts.push(attempt_num);
                    }
                    LifecycleEvent::RouteCompleted { result, .. } => {
                        regional.push(result.unwrap().vertex_regional_endpoint);
                    }
                    LifecycleEvent::RequestTerminated { .. } => break,
                    _ => {}
                }
            }
        })
        .await
        .expect("the session terminates");
        (attempts, regional)
    }
}

impl LiveProxy {
    /// Every interval of a session that moved once is attributed once.
    async fn assert_move_timings(&mut self) {
        let mut reserve_ms = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), self.events.recv())
                .await
                .expect("the session terminates")
                .unwrap();
            match event {
                LifecycleEvent::LimitDecision {
                    decision:
                        cc_lb_lifecycle::LimitDecisionKind::Reserved {
                            limit_reserve_ms, ..
                        },
                    ..
                } => reserve_ms.push(limit_reserve_ms.unwrap()),
                LifecycleEvent::RequestTerminated {
                    duration_ms,
                    proxy_setup_ms,
                    setup_timings,
                    io_timings,
                    attempt_timings,
                    upstream_body_ms,
                    ..
                } => {
                    let work_ms = STAGE_WORK.as_secs_f64() * 1_000.0;
                    let setup_ms = proxy_setup_ms.unwrap();
                    assert_eq!(reserve_ms.len(), 2);
                    assert!(
                        reserve_ms.iter().all(|ms| *ms <= setup_ms + 1),
                        "{reserve_ms:?} > {setup_ms}"
                    );
                    assert!(
                        setup_timings.prepare_signer_ms.unwrap() <= (setup_ms + 1) as f64,
                        "{setup_timings:?} > {setup_ms}"
                    );
                    // The rejected connection, its replacement's admission and
                    // its replacement's credentials.
                    let overhead_ms = io_timings.retry_overhead_ms.unwrap();
                    assert!(overhead_ms >= 3.0 * work_ms, "{overhead_ms}");
                    let session_ms = upstream_body_ms.unwrap() as f64;
                    let wait_ms = io_timings.response_body_wait_ms.unwrap();
                    assert!(
                        wait_ms >= work_ms.min(session_ms) && wait_ms <= session_ms,
                        "{wait_ms} of {session_ms}"
                    );
                    let before = setup_ms as f64 + overhead_ms;
                    let total = (duration_ms + 1) as f64;
                    let ttfb_ms = attempt_timings.upstream_ttfb_ms.unwrap() as f64;
                    assert!(before + session_ms <= total, "{session_ms} in {total}");
                    assert!(before + ttfb_ms <= total, "{ttfb_ms} in {total}");
                    return;
                }
                _ => {}
            }
        }
    }
}

/// Work that makes a timed stage measurable.
const STAGE_WORK: Duration = Duration::from_millis(20);

fn work(duration: Duration) {
    let started = std::time::Instant::now();
    while started.elapsed() < duration {
        std::hint::spin_loop();
    }
}

struct RegionalEstimator;

impl cc_lb_engine::LimitCostEstimator for RegionalEstimator {
    fn estimate_max(&self, _: &str, _: u64, _: u64, _: Option<&str>) -> Option<i64> {
        Some(100)
    }

    fn estimate_max_with_local_cache(
        &self,
        _: &str,
        _: cc_lb_pricing::LocalCacheInputEstimate,
        _: u64,
        _: Option<&str>,
    ) -> Option<i64> {
        Some(100)
    }

    fn with_vertex_regional_uplift(&self, _: &str, cost_micros: i64) -> i64 {
        work(STAGE_WORK);
        cost_micros + 10
    }
}

/// Gives the fixture principal one limit over an hour.
fn set_limit(state: &mut ProxyState, kind: cc_lb_storage_api::principal::LimitKind, cap: i64) {
    let limit = cc_lb_storage_api::principal::Limit {
        kind,
        window_secs: 3600,
        cap_micros: cap,
    };
    let view = state.dynamic_view.load();
    state.dynamic_view.store(
        cc_lb_control::DynamicViewBuilder::from_view(&view)
            .principal_view(Arc::new(PrincipalView::for_tests(
                TEST_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                vec![limit],
                HashMap::new(),
            )))
            .build(),
    );
}

#[tokio::test]
async fn qa_loc_live_move_replaces_the_reservation_with_the_regional_estimate() {
    for (cap, admitted) in [(110, true), (105, false)] {
        let provider = LiveProvider::bind().await;
        let mut proxy = LiveProxy::start_with(
            upstream(provider.base_url(), &["us"]),
            |lifecycle| {
                with_static_limit_subject(
                    lifecycle,
                    LimitEngine::new(
                        Arc::new(KeyConcurrencyManager::new()),
                        Arc::new(cc_lb_clock::SystemClock),
                    ),
                    TEST_PRINCIPAL.to_owned(),
                    TEST_KEY.key_id.clone(),
                    TEST_KEY.record.clone(),
                )
                .with_limit_cost_estimator(Arc::new(RegionalEstimator))
            },
            |state| {
                set_limit(state, cc_lb_storage_api::principal::LimitKind::CostUsd, cap);
            },
        )
        .await;
        let mut client = proxy.connect().await;
        client.send(setup()).await.unwrap();
        let turn = UpstreamMessage::Text(r#"{"clientContent":{"turnComplete":true}}"#.into());
        client.send(turn.clone()).await.unwrap();
        let (mut socket, _, _) = provider.accept().await;
        work(STAGE_WORK);
        socket
            .send(close(1008, &rejection("global")))
            .await
            .unwrap();
        if admitted {
            // Both estimates together would exceed the cap.
            let (mut serving, location, _) = provider.accept().await;
            assert_eq!(location, "us");
            serving.send(setup_complete()).await.unwrap();
            assert_eq!(next(&mut client).await, setup_complete());
            assert_eq!(next(&mut serving).await, turn);
            work(STAGE_WORK);
            let answer = UpstreamMessage::Text(r#"{"serverContent":{"turnComplete":true}}"#.into());
            serving.send(answer.clone()).await.unwrap();
            assert_eq!(next(&mut client).await, answer);
            client.close(None).await.unwrap();
            while serving.next().await.is_some() {}
            proxy.assert_move_timings().await;
        } else {
            assert_eq!(local_close(&mut client).await.0, 1011);
            let (attempts, regional) = proxy.finished_events().await;
            assert_eq!(attempts, [1], "the refused move never dialed");
            assert_eq!(regional, [false, true]);
            provider.assert_no_pending_connection();
        }
    }
}

/// Hands out one Google access token and counts the exchanges.
#[derive(Debug, Default)]
struct GoogleExchange(AtomicU64);

#[async_trait]
impl cc_lb_wif::Stage2Transport for GoogleExchange {
    async fn post(
        &self,
        _request: cc_lb_wif::Stage2Request,
    ) -> Result<cc_lb_wif::Stage2Response, cc_lb_credential_runtime::TransportError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(cc_lb_wif::Stage2Response {
            status: 200,
            headers: vec![],
            body: br#"{"access_token":"wif-token","issued_token_type":"urn:ietf:params:oauth:token-type:access_token","token_type":"Bearer","expires_in":3600}"#.to_vec(),
        })
    }
}

#[tokio::test]
async fn qa_loc_wif_credential_serves_the_model_from_a_fallback_location() {
    use base64::Engine as _;
    let provider = LiveProvider::bind().await;
    let dir = tempfile::tempdir().unwrap();
    // The runtime resolves the subject path before comparing it to its roots.
    let root = dir.path().canonicalize().unwrap();
    let subject = root.join("subject.jwt");
    let encode = |part: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(part);
    let jwt = format!(
        "{}.{}.sig",
        encode(r#"{"alg":"RS256"}"#),
        encode(r#"{"aud":"api://cc-lb-test","exp":4102444800}"#)
    );
    std::fs::write(&subject, jwt).unwrap();

    let mut signed = upstream(provider.base_url(), &["us"]);
    signed.base_url = None;
    signed.credential_mode = cc_lb_domain::CredentialMode::Wif;
    signed.wif_config = Some(cc_lb_domain::WifConfig::inline(
        cc_lb_domain::WifSubjectSource::File {
            path: subject.to_str().unwrap().to_owned(),
        },
        cc_lb_domain::WifExchangeConfig::GoogleSts {
            workload_identity_provider: "//iam.googleapis.com/projects/123456789012/locations/global/workloadIdentityPools/pool/providers/provider".to_owned(),
            expected_audience: Some("api://cc-lb-test".to_owned()),
            service_account_email: None,
            quota_project_id: Some("quota-project".to_owned()),
            scopes: Vec::new(),
        },
    ));
    let store = Arc::new(
        cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", Arc::new(cc_lb_clock::SystemClock))
            .await
            .unwrap(),
    );
    let exchange = Arc::new(GoogleExchange::default());
    let factory = crate::dynamic_view_builder::wif_signer_factory(
        signed.clone(),
        store,
        root,
        exchange.clone(),
    );
    // Only the served copy points at the loopback provider.
    let mut served = signed;
    served.base_url = Some(provider.base_url());
    let mut proxy = LiveProxy::start(served, |state| {
        let view = state.dynamic_view.load();
        state.dynamic_view.store(
            cc_lb_control::DynamicViewBuilder::from_view(&view)
                .signer_factory(factory)
                .build(),
        );
    })
    .await;

    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    for (expected, answer) in [
        ("global", close(1008, &rejection("global"))),
        ("us", setup_complete()),
    ] {
        let (mut socket, location, _, headers) = provider.accept_with_headers().await;
        assert_eq!(location, expected);
        assert_eq!(headers["authorization"], "Bearer wif-token");
        assert_eq!(headers["x-goog-user-project"], "quota-project");
        socket.send(answer).await.unwrap();
        if expected == "us" {
            assert_eq!(next(&mut client).await, setup_complete());
            client.close(None).await.unwrap();
            while socket.next().await.is_some() {}
        }
    }
    assert_eq!(
        proxy.finished_events().await,
        (vec![1, 2], vec![false, true])
    );
    assert_eq!(exchange.0.load(Ordering::SeqCst), 1, "one shared token");
}

#[tokio::test]
async fn qa_loc_live_unrelated_rejection_survives_queued_client_data() {
    const REASON: &str = "Request contains an invalid argument.";
    // The defect was a coin flip per relayed frame.
    for _ in 0..20 {
        let provider = LiveProvider::bind().await;
        let proxy = LiveProxy::start(upstream(provider.base_url(), &["us"]), |_| {}).await;
        let mut client = proxy.connect().await;
        client.send(setup()).await.unwrap();
        for index in 0..8 {
            client
                .send(UpstreamMessage::Text(format!("audio-{index}").into()))
                .await
                .unwrap();
        }
        let (mut socket, _, _) = provider.accept().await;
        sync(&mut client).await;
        socket.send(close(1008, REASON)).await.unwrap();
        assert_eq!(next_close(&mut client).await, (1008, REASON.to_owned()));
        provider.assert_no_pending_connection();
    }
}

#[tokio::test]
async fn qa_loc_live_client_close_during_hold_is_acknowledged() {
    let provider = LiveProvider::bind().await;
    let mut proxy = LiveProxy::start(upstream(provider.base_url(), &["us"]), |_| {}).await;
    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    let (_socket, _, _) = provider.accept().await;
    sync(&mut client).await;
    client.send(close(1000, "done")).await.unwrap();
    assert_eq!(next_close(&mut client).await, (1000, "done".to_owned()));
    let end = tokio::time::timeout(Duration::from_secs(5), client.next())
        .await
        .unwrap();
    assert!(end.is_none(), "the closing handshake completes: {end:?}");
    proxy.finished_events().await;
}

#[tokio::test]
async fn qa_loc_live_every_physical_handshake_is_one_attempt() {
    // `refused` handshakes answer 401 before the one that upgrades.
    for (refused, expected) in [([true, false], [1, 2, 3]), ([false, true], [1, 2, 3])] {
        let provider = LiveProvider::bind().await;
        let mut proxy = LiveProxy::start(upstream(provider.base_url(), &["us"]), |_| {}).await;
        let mut client = proxy.connect().await;
        client.send(setup()).await.unwrap();
        if refused[0] {
            provider.refuse("401 Unauthorized").await;
        }
        let (mut socket, _, _) = provider.accept().await;
        socket
            .send(close(1008, &rejection("global")))
            .await
            .unwrap();
        if refused[1] {
            provider.refuse("401 Unauthorized").await;
        }
        let (mut serving, location, _) = provider.accept().await;
        assert_eq!(location, "us");
        serving.send(setup_complete()).await.unwrap();
        assert_eq!(next(&mut client).await, setup_complete());
        client.close(None).await.unwrap();
        while serving.next().await.is_some() {}
        assert_eq!(proxy.finished_events().await.0, expected);
    }
}

/// Returns once the proxy has read every frame the client sent before.
async fn sync(client: &mut ClientSocket) {
    client
        .send(UpstreamMessage::Ping(Bytes::from_static(b"sync")))
        .await
        .unwrap();
    loop {
        match next(client).await {
            UpstreamMessage::Pong(payload) if payload.as_ref() == b"sync" => return,
            UpstreamMessage::Pong(_) => {}
            other => panic!("only a pong may arrive before setup completes, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn qa_loc_live_rejected_model_moves_once_and_replays_early_frames_in_order() {
    for binary in [false, true] {
        let provider = LiveProvider::bind().await;
        let mut proxy = LiveProxy::start(upstream(provider.base_url(), &["us"]), |_| {}).await;
        let mut client = proxy.connect().await;
        let first = if binary {
            UpstreamMessage::Binary(setup().into_data())
        } else {
            setup()
        };
        client.send(first).await.unwrap();
        for index in 0..3 {
            client
                .send(UpstreamMessage::Text(format!("audio-{index}").into()))
                .await
                .unwrap();
        }

        let (mut rejected, location, _) = provider.accept().await;
        assert_eq!(location, "global");
        sync(&mut client).await;
        rejected
            .send(close(1008, &rejection("global")))
            .await
            .unwrap();

        let (mut serving, location, sent_setup) = provider.accept().await;
        assert_eq!(location, "us");
        assert_eq!(sent_setup.is_binary(), binary, "the setup keeps its opcode");
        client
            .send(UpstreamMessage::Text("audio-3".into()))
            .await
            .unwrap();
        serving.send(setup_complete()).await.unwrap();
        for index in 0..4 {
            assert_eq!(
                next(&mut serving).await,
                UpstreamMessage::Text(format!("audio-{index}").into())
            );
        }
        serving
            .send(UpstreamMessage::Text("transcript".into()))
            .await
            .unwrap();
        assert_eq!(next(&mut client).await, setup_complete());
        assert_eq!(
            next(&mut client).await,
            UpstreamMessage::Text("transcript".into()),
            "setup completes exactly once"
        );
        client.close(None).await.unwrap();
        while serving.next().await.is_some() {}

        let (attempts, regional) = proxy.finished_events().await;
        assert_eq!(attempts, [1, 2]);
        assert_eq!(regional, [false, true]);

        // The next session starts where the model is served.
        let mut client = proxy.connect().await;
        client.send(setup()).await.unwrap();
        let (_serving, location, _) = provider.accept().await;
        assert_eq!(location, "us");
        assert_eq!(proxy.signed_locations(), ["global", "us", "us"]);
    }
}

#[tokio::test]
async fn qa_loc_live_other_closes_never_move_the_session() {
    let other_model = "Publisher model `projects/project-123/locations/global/publishers/google/models/other` was not found";
    for (complete, code, reason) in [
        (true, 1008, rejection("global")),
        (
            false,
            1008,
            "Request contains an invalid argument.".to_owned(),
        ),
        (false, 1008, other_model.to_owned()),
        (false, 1011, rejection("global")),
    ] {
        let provider = LiveProvider::bind().await;
        let proxy = LiveProxy::start(upstream(provider.base_url(), &["us"]), |_| {}).await;
        let mut client = proxy.connect().await;
        client.send(setup()).await.unwrap();
        let (mut socket, _, _) = provider.accept().await;
        if complete {
            socket.send(setup_complete()).await.unwrap();
            assert_eq!(next(&mut client).await, setup_complete());
        }
        socket.send(close(code, &reason)).await.unwrap();
        assert_eq!(next_close(&mut client).await, (code, reason));
        provider.assert_no_pending_connection();
        assert_eq!(proxy.signed_locations(), ["global"]);

        // Nothing was learned, so the next session uses the primary again.
        let mut client = proxy.connect().await;
        client.send(setup()).await.unwrap();
        assert_eq!(provider.accept().await.1, "global");
    }
}

#[tokio::test]
async fn qa_loc_live_returns_the_first_rejection_when_no_location_serves_the_model() {
    let provider = LiveProvider::bind().await;
    let mut proxy = LiveProxy::start(upstream(provider.base_url(), &["us", "eu"]), |_| {}).await;
    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    for expected in ["global", "us", "eu"] {
        let (mut socket, location, _) = provider.accept().await;
        assert_eq!(location, expected);
        socket
            .send(close(1008, &rejection(expected)))
            .await
            .unwrap();
    }
    assert_eq!(next_close(&mut client).await, (1008, rejection("global")));
    assert_eq!(proxy.finished_events().await.0, [1, 2, 3]);

    // Known rejections cost one attempt at the primary, not another sweep.
    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    let (mut socket, location, _) = provider.accept().await;
    assert_eq!(location, "global");
    socket
        .send(close(1008, &rejection("global")))
        .await
        .unwrap();
    assert_eq!(next_close(&mut client).await, (1008, rejection("global")));
    provider.assert_no_pending_connection();
}

/// The affinity store of a deployment, shared by its replicas.
struct OwnerStore {
    inner: cc_lb_storage_sqlite::SqliteStorage,
    fail_binds: AtomicBool,
    fail_lookups: AtomicBool,
    calls: AtomicU64,
    /// A bind waits while a test holds this.
    binding: tokio::sync::Mutex<()>,
    /// A lookup waits while a test holds this.
    lookup: tokio::sync::Mutex<()>,
}

impl OwnerStore {
    async fn new() -> Arc<Self> {
        let inner = cc_lb_storage_sqlite::open_sqlite(
            "sqlite::memory:",
            Arc::new(cc_lb_clock::SystemClock),
        )
        .await
        .unwrap();
        inner.initialize().await.unwrap();
        Arc::new(Self {
            inner,
            fail_binds: AtomicBool::new(false),
            fail_lookups: AtomicBool::new(false),
            calls: AtomicU64::new(0),
            binding: tokio::sync::Mutex::new(()),
            lookup: tokio::sync::Mutex::new(()),
        })
    }

    /// Stores `record`, returning the copy that a proxy serves.
    async fn add(&self, mut record: UpstreamRecord) -> UpstreamRecord {
        let created = cc_lb_storage_api::UpstreamStore::create(
            &self.inner,
            cc_lb_storage_api::UpstreamCreate {
                id: record.id,
                name: record.name.clone(),
                kind: record.kind,
                // Storage forbids a custom origin next to fallbacks.
                base_url: None,
                api_key_ciphertext: Some(vec![1]),
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: record.vertex.clone(),
                vertex_credential_type: record
                    .vertex
                    .is_some()
                    .then_some(cc_lb_domain::VertexCredentialType::ServiceAccount),
                vertex_quota_project_id: None,
                api_key_access: None,
            },
        )
        .await
        .unwrap();
        record.revision = created.revision;
        record
    }

    async fn replica(self: &Arc<Self>, records: &[UpstreamRecord]) -> LiveProxy {
        let store = Arc::clone(self);
        LiveProxy::start_full(
            records.to_vec(),
            Arc::new(FixtureKeyStore),
            |lifecycle| lifecycle.with_upstream_affinity_store(store),
            |_| {},
        )
        .await
    }
}

fn storage_down() -> cc_lb_storage_api::StorageError {
    cc_lb_storage_api::StorageError::Conflict {
        message: "storage is down".to_owned(),
    }
}

#[async_trait]
impl cc_lb_storage_api::UpstreamAffinityStore for OwnerStore {
    async fn read_upstream_owner_epoch(
        &self,
        upstream_id: Uuid,
        expected_spec_revision: u64,
    ) -> StorageResult<Option<u64>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner
            .read_upstream_owner_epoch(upstream_id, expected_spec_revision)
            .await
    }

    async fn resolve_upstream_affinities(
        &self,
        keys: &[cc_lb_storage_api::UpstreamAffinityKey],
        now_unix_secs: u64,
        ttl_secs: u64,
    ) -> StorageResult<Vec<cc_lb_storage_api::UpstreamAffinityBinding>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _lookup = self.lookup.lock().await;
        if self.fail_lookups.load(Ordering::SeqCst) {
            return Err(storage_down());
        }
        self.inner
            .resolve_upstream_affinities(keys, now_unix_secs, ttl_secs)
            .await
    }

    async fn bind_upstream_affinities(
        &self,
        bindings: &[cc_lb_storage_api::UpstreamAffinityBinding],
        now_unix_secs: u64,
        ttl_secs: u64,
    ) -> StorageResult<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _binding = self.binding.lock().await;
        if self.fail_binds.load(Ordering::SeqCst) {
            return Err(storage_down());
        }
        self.inner
            .bind_upstream_affinities(bindings, now_unix_secs, ttl_secs)
            .await
    }

    async fn purge_expired_upstream_affinities(
        &self,
        now_unix_secs: u64,
        ttl_secs: u64,
        batch_size: usize,
    ) -> StorageResult<u64> {
        self.inner
            .purge_expired_upstream_affinities(now_unix_secs, ttl_secs, batch_size)
            .await
    }
}

fn resumption_setup(field: &str) -> UpstreamMessage {
    UpstreamMessage::Text(format!(r#"{{"setup":{{"model":"models/{MODEL}",{field}}}}}"#).into())
}

fn resume(handle: &str) -> UpstreamMessage {
    resumption_setup(&format!(r#""sessionResumption":{{"handle":"{handle}"}}"#))
}

fn handle_update(handle: &str) -> UpstreamMessage {
    UpstreamMessage::Binary(
        format!(r#"{{"sessionResumptionUpdate":{{"newHandle":"{handle}","resumable":true}}}}"#)
            .into(),
    )
}

/// Runs a session on the location that accepts it until the client holds every
/// handle in `updates`.
async fn issue_handles(
    client: &mut ClientSocket,
    serving: &mut ProviderSocket,
    updates: &[UpstreamMessage],
) {
    serving.send(setup_complete()).await.unwrap();
    assert_eq!(next(client).await, setup_complete());
    for update in updates {
        serving.send(update.clone()).await.unwrap();
        assert_eq!(&next(client).await, update);
    }
    client.close(None).await.unwrap();
    while serving.next().await.is_some() {}
}

/// The close of a session whose handle belongs to an unusable upstream.
fn owner_unavailable() -> (u16, String) {
    let reason =
        "the upstream that owns the referenced provider state is not eligible for this request";
    (1008, reason.to_owned())
}

#[tokio::test]
async fn qa_loc_live_handle_resumes_at_the_location_that_issued_it() {
    let store = OwnerStore::new().await;
    let provider = LiveProvider::bind().await;
    let record = store.add(upstream(provider.base_url(), &["us"])).await;
    let proxy = store.replica(std::slice::from_ref(&record)).await;
    let mut client = proxy.connect().await;
    client
        .send(resumption_setup(r#""sessionResumption":{}"#))
        .await
        .unwrap();
    let (mut socket, _, _) = provider.accept().await;
    socket
        .send(close(1008, &rejection("global")))
        .await
        .unwrap();
    let (mut serving, location, _) = provider.accept().await;
    assert_eq!(location, "us");
    issue_handles(
        &mut client,
        &mut serving,
        &[
            handle_update("binary"),
            UpstreamMessage::Text(
                r#"{"session_resumption_update":{"new_handle":"text","resumable":true}}"#.into(),
            ),
            UpstreamMessage::Text(r#"{"sessionResumptionUpdate":{"resumable":false}}"#.into()),
        ],
    )
    .await;

    for setup in [
        resume("binary"),
        resumption_setup(r#""session_resumption":{"handle":"text"}"#),
    ] {
        // Another replica has not learned that global refuses the model.
        let proxy = store.replica(std::slice::from_ref(&record)).await;
        let mut client = proxy.connect().await;
        client.send(setup).await.unwrap();
        let (mut socket, location, _) = provider.accept().await;
        assert_eq!(location, "us", "the first dial reaches the session");
        socket.send(close(1008, &rejection("us"))).await.unwrap();
        assert_eq!(next_close(&mut client).await, (1008, rejection("us")));
        provider.assert_no_pending_connection();
    }
}

#[tokio::test]
async fn qa_loc_live_handle_stays_with_the_upstream_that_issued_it() {
    for kind in [UpstreamKind::VertexCredential, UpstreamKind::GeminiApiKey] {
        let store = OwnerStore::new().await;
        let first = LiveProvider::bind().await;
        let issuer = LiveProvider::bind().await;
        let mut records = Vec::new();
        for (id, provider) in [(1, &first), (2, &issuer)] {
            let mut record = upstream(provider.base_url(), &[]);
            record.id = Uuid::from_u128(id);
            record.name = format!("live-{id}");
            record.kind = kind;
            if kind == UpstreamKind::GeminiApiKey {
                record.vertex = None;
            }
            records.push(store.add(record).await);
        }
        {
            let proxy = store.replica(&records[1..]).await;
            let mut client = proxy.connect().await;
            client
                .send(resumption_setup(r#""sessionResumption":{}"#))
                .await
                .unwrap();
            let (mut serving, _, _) = issuer.accept().await;
            issue_handles(&mut client, &mut serving, &[handle_update("handle-1")]).await;
        }
        let proxy = store.replica(&records).await;
        let mut client = proxy.connect().await;
        client.send(resume("handle-1")).await.unwrap();
        let (mut serving, _, _) = issuer.accept().await;
        serving.send(setup_complete()).await.unwrap();
        assert_eq!(next(&mut client).await, setup_complete());
        first.assert_no_pending_connection();

        // An unavailable owner is an error, never another upstream.
        records[1].enabled = false;
        let proxy = store.replica(&records).await;
        let mut client = proxy.connect().await;
        client.send(resume("handle-1")).await.unwrap();
        assert_eq!(local_close(&mut client).await, owner_unavailable());
        first.assert_no_pending_connection();
        issuer.assert_no_pending_connection();
    }
}

/// Resolves the fixture key to another principal.
struct OtherPrincipalKeys;

const OTHER_PRINCIPAL: &str = "principal-other";

#[async_trait]
impl ManagedKeyStore for OtherPrincipalKeys {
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
        _principal_id: &str,
        key_id: &str,
    ) -> StorageResult<Option<StoredApiKeyRecord>> {
        FixtureKeyStore.get(TEST_PRINCIPAL, key_id).await
    }

    async fn lookup_by_index_hash(
        &self,
        index_hash: &[u8; 32],
    ) -> StorageResult<Option<(String, String, StoredApiKeyRecord)>> {
        let found = FixtureKeyStore.lookup_by_index_hash(index_hash).await?;
        Ok(found.map(|(_, key_id, record)| (OTHER_PRINCIPAL.to_owned(), key_id, record)))
    }

    async fn list_by_principal(
        &self,
        _principal_id: &str,
    ) -> StorageResult<Vec<StoredApiKeyRecord>> {
        FixtureKeyStore.list_by_principal(TEST_PRINCIPAL).await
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
        FixtureKeyStore
            .revoke_zero_secrets(principal_id, key_id)
            .await
    }
}

#[tokio::test]
async fn qa_loc_live_handle_binding_belongs_to_its_principal_and_owner_identity() {
    let store = OwnerStore::new().await;
    let provider = LiveProvider::bind().await;
    let mut record = store.add(upstream(provider.base_url(), &["us"])).await;
    let proxy = store.replica(std::slice::from_ref(&record)).await;
    let mut client = proxy.connect().await;
    client
        .send(resumption_setup(r#""sessionResumption":{}"#))
        .await
        .unwrap();
    let (mut socket, _, _) = provider.accept().await;
    socket
        .send(close(1008, &rejection("global")))
        .await
        .unwrap();
    let (mut serving, _, _) = provider.accept().await;
    issue_handles(&mut client, &mut serving, &[handle_update("handle-1")]).await;

    // The binding reveals nothing to another principal: ordinary selection.
    let affinity = Arc::clone(&store);
    let proxy = LiveProxy::start_full(
        vec![record.clone()],
        Arc::new(OtherPrincipalKeys),
        |lifecycle| lifecycle.with_upstream_affinity_store(affinity),
        |state| {
            let view = state.dynamic_view.load();
            let principals = PrincipalView::for_tests(
                OTHER_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                Vec::new(),
                HashMap::new(),
            );
            state.dynamic_view.store(
                cc_lb_control::DynamicViewBuilder::from_view(&view)
                    .principal_view(Arc::new(principals))
                    .build(),
            );
        },
    )
    .await;
    let mut client = proxy.connect().await;
    client.send(resume("handle-1")).await.unwrap();
    let (_socket, location, _) = provider.accept().await;
    assert_eq!(location, "global");

    // The same upstream now names another project.
    let config = record.vertex.as_mut().unwrap();
    config.target = cc_lb_domain::VertexTarget::Regional {
        project_id: "project-456".into(),
        location: "global".into(),
    };
    record.revision = cc_lb_storage_api::UpstreamStore::update(
        &store.inner,
        record.id,
        record.revision,
        cc_lb_storage_api::UpstreamUpdate {
            vertex: Some(record.vertex.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .revision;
    let proxy = store.replica(&[record]).await;
    let mut client = proxy.connect().await;
    client.send(resume("handle-1")).await.unwrap();
    assert_eq!(local_close(&mut client).await, owner_unavailable());
    provider.assert_no_pending_connection();
}

#[tokio::test]
async fn qa_loc_live_handle_of_a_removed_location_is_refused() {
    let store = OwnerStore::new().await;
    let provider = LiveProvider::bind().await;
    let mut record = store.add(upstream(provider.base_url(), &["us"])).await;
    let proxy = store.replica(std::slice::from_ref(&record)).await;
    let mut client = proxy.connect().await;
    client
        .send(resumption_setup(r#""sessionResumption":{}"#))
        .await
        .unwrap();
    let (mut socket, _, _) = provider.accept().await;
    socket
        .send(close(1008, &rejection("global")))
        .await
        .unwrap();
    let (mut serving, _, _) = provider.accept().await;
    issue_handles(&mut client, &mut serving, &[handle_update("handle-1")]).await;

    record.vertex.as_mut().unwrap().fallback_locations.clear();
    record.revision = cc_lb_storage_api::UpstreamStore::update(
        &store.inner,
        record.id,
        record.revision,
        cc_lb_storage_api::UpstreamUpdate {
            vertex: Some(record.vertex.clone()),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .revision;
    let proxy = store.replica(&[record]).await;
    let mut client = proxy.connect().await;
    client.send(resume("handle-1")).await.unwrap();
    assert_eq!(local_close(&mut client).await, owner_unavailable());
    provider.assert_no_pending_connection();
}

#[tokio::test]
async fn qa_loc_live_unknown_handle_moves_past_a_location_that_refuses_the_model() {
    for key in ["sessionResumption", "session_resumption"] {
        let store = OwnerStore::new().await;
        let provider = LiveProvider::bind().await;
        let record = store.add(upstream(provider.base_url(), &["us"])).await;
        let proxy = store.replica(&[record]).await;
        let mut client = proxy.connect().await;
        client
            .send(resumption_setup(&format!(
                r#""{key}":{{"handle":"issued-elsewhere"}}"#
            )))
            .await
            .unwrap();
        let (mut socket, location, _) = provider.accept().await;
        assert_eq!(location, "global");
        socket
            .send(close(1008, &rejection("global")))
            .await
            .unwrap();
        let (mut serving, location, sent) = provider.accept().await;
        assert_eq!(location, "us");
        let sent: Value = serde_json::from_slice(&sent.into_data()).unwrap();
        assert_eq!(sent["setup"][key]["handle"], "issued-elsewhere");
        serving.send(setup_complete()).await.unwrap();
        assert_eq!(next(&mut client).await, setup_complete());
    }
}

#[tokio::test]
async fn qa_loc_live_handle_is_never_delivered_without_its_binding() {
    let store = OwnerStore::new().await;
    let provider = LiveProvider::bind().await;
    let record = store.add(upstream(provider.base_url(), &["us"])).await;
    let proxy = store.replica(&[record]).await;

    // A session that did not ask for resumption costs no storage work.
    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    let (mut serving, _, _) = provider.accept().await;
    issue_handles(&mut client, &mut serving, &[handle_update("unasked")]).await;
    assert_eq!(store.calls.load(Ordering::SeqCst), 0);

    store.fail_binds.store(true, Ordering::SeqCst);
    let mut client = proxy.connect().await;
    client
        .send(resumption_setup(r#""sessionResumption":{}"#))
        .await
        .unwrap();
    let (mut serving, _, _) = provider.accept().await;
    serving.send(setup_complete()).await.unwrap();
    assert_eq!(next(&mut client).await, setup_complete());
    serving.send(handle_update("lost")).await.unwrap();
    assert_eq!(
        local_close(&mut client).await,
        (1011, "session resumption is unavailable".to_owned())
    );
    while serving.next().await.is_some() {}

    store.fail_lookups.store(true, Ordering::SeqCst);
    let mut client = proxy.connect().await;
    client.send(resume("handle-1")).await.unwrap();
    assert_eq!(
        local_close(&mut client).await,
        (
            1011,
            "upstream affinity is unavailable for opaque request content".to_owned()
        )
    );
    provider.assert_no_pending_connection();
}

#[tokio::test]
async fn qa_loc_live_slow_handle_binding_holds_only_its_own_frame() {
    let store = OwnerStore::new().await;
    let provider = LiveProvider::bind().await;
    let record = store.add(upstream(provider.base_url(), &["us"])).await;
    let proxy = store.replica(&[record]).await;
    for update in [
        handle_update("binary"),
        UpstreamMessage::Text(r#"{"sessionResumptionUpdate":{"newHandle":"text"}}"#.into()),
    ] {
        let mut client = proxy.connect().await;
        client
            .send(resumption_setup(r#""sessionResumption":{}"#))
            .await
            .unwrap();
        let (mut serving, _, _) = provider.accept().await;
        serving.send(setup_complete()).await.unwrap();
        assert_eq!(next(&mut client).await, setup_complete());

        let held = store.binding.lock().await;
        let calls = store.calls.load(Ordering::SeqCst);
        serving.send(update.clone()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while store.calls.load(Ordering::SeqCst) == calls {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the handle is bound before delivery");
        for index in 0..3 {
            let audio = UpstreamMessage::Text(format!("audio-{index}").into());
            client.send(audio.clone()).await.unwrap();
            assert_eq!(next(&mut serving).await, audio);
        }
        assert!(
            client.next().now_or_never().is_none(),
            "an unbound handle must not reach the client"
        );
        drop(held);
        assert_eq!(next(&mut client).await, update);
        client.close(None).await.unwrap();
        while serving.next().await.is_some_and(|frame| frame.is_ok()) {}
    }
}

#[tokio::test]
async fn qa_loc_live_without_fallbacks_relays_the_rejection_and_early_frames_unheld() {
    let provider = LiveProvider::bind().await;
    let proxy = LiveProxy::start(upstream(provider.base_url(), &[]), |_| {}).await;
    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    client
        .send(UpstreamMessage::Text("early".into()))
        .await
        .unwrap();
    let (mut socket, location, _) = provider.accept().await;
    assert_eq!(location, "global");
    assert_eq!(
        next(&mut socket).await,
        UpstreamMessage::Text("early".into())
    );
    socket
        .send(close(1008, &rejection("global")))
        .await
        .unwrap();
    assert_eq!(next_close(&mut client).await, (1008, rejection("global")));
    provider.assert_no_pending_connection();
    assert_eq!(proxy.signed_locations(), ["primary-only"]);
}

#[tokio::test]
async fn qa_loc_live_held_frames_are_bounded() {
    let provider = LiveProvider::bind().await;
    let proxy = LiveProxy::start(upstream(provider.base_url(), &["us"]), |state| {
        state.body_caps.messages = 4096;
    })
    .await;
    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    let (mut socket, _, _) = provider.accept().await;
    for _ in 0..3 {
        client
            .send(UpstreamMessage::Binary(vec![0; 2000].into()))
            .await
            .unwrap();
    }
    assert_eq!(next_close(&mut client).await.0, 1009);
    assert!(matches!(next(&mut socket).await, UpstreamMessage::Close(_)));
    provider.assert_no_pending_connection();
}

#[tokio::test]
async fn qa_loc_live_client_close_or_drain_during_hold_never_reconnects() {
    for drain in [false, true] {
        let provider = LiveProvider::bind().await;
        let mut proxy = LiveProxy::start(upstream(provider.base_url(), &["us"]), |_| {}).await;
        let mut client = proxy.connect().await;
        client.send(setup()).await.unwrap();
        let (mut socket, _, _) = provider.accept().await;
        sync(&mut client).await;
        if drain {
            proxy.drain.trigger();
            socket
                .send(close(1008, &rejection("global")))
                .await
                .unwrap();
            assert!(matches!(next(&mut client).await, UpstreamMessage::Close(_)));
        } else {
            client.close(None).await.unwrap();
            assert!(matches!(next(&mut socket).await, UpstreamMessage::Close(_)));
        }
        proxy.finished_events().await;
        provider.assert_no_pending_connection();
    }
}

#[tokio::test]
async fn qa_loc_live_silent_provider_receives_held_frames_after_the_hold() {
    let provider = LiveProvider::bind().await;
    let proxy = LiveProxy::start(upstream(provider.base_url(), &["us"]), |_| {}).await;
    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    client
        .send(UpstreamMessage::Text("early".into()))
        .await
        .unwrap();
    let (mut socket, _, _) = provider.accept().await;
    sync(&mut client).await;
    assert!(socket.next().now_or_never().is_none(), "the frame is held");
    tokio::time::pause();
    tokio::time::advance(crate::app::realtime_websocket::LIVE_SETUP_HOLD).await;
    tokio::time::resume();
    assert_eq!(
        next(&mut socket).await,
        UpstreamMessage::Text("early".into())
    );
    socket.send(setup_complete()).await.unwrap();
    assert_eq!(next(&mut client).await, setup_complete());
}

#[tokio::test]
async fn qa_loc_live_failed_second_handshake_reports_its_status() {
    let provider = LiveProvider::bind().await;
    let mut proxy = LiveProxy::start(upstream(provider.base_url(), &["us", "eu"]), |_| {}).await;
    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    let (mut socket, _, _) = provider.accept().await;
    socket
        .send(close(1008, &rejection("global")))
        .await
        .unwrap();

    provider.refuse("429 Too Many Requests").await;

    assert_eq!(local_close(&mut client).await.0, 1011);
    assert_eq!(proxy.finished_events().await.0, [1, 2]);
    provider.assert_no_pending_connection();
    assert_eq!(proxy.signed_locations(), ["global", "us"]);
}

#[tokio::test]
async fn live_vertex_usage_uses_developer_names_and_keeps_every_other_byte() {
    // The first two frames were measured on Vertex.
    let cases: &[(&str, &str)] = &[
        (
            r#"{"usageMetadata":{"promptTokenCount":25,"candidatesTokenCount":25,"totalTokenCount":50,"promptTokensDetails":[{"modality":"AUDIO","tokenCount":25}],"candidatesTokensDetails":[{"modality":"AUDIO","tokenCount":25}]}}"#,
            r#"{"usageMetadata":{"promptTokenCount":25,"responseTokenCount":25,"totalTokenCount":50,"promptTokensDetails":[{"modality":"AUDIO","tokenCount":25}],"responseTokensDetails":[{"modality":"AUDIO","tokenCount":25}]}}"#,
        ),
        (
            r#"{"serverContent":{"turnComplete":true},"usageMetadata":{"promptTokenCount":123,"candidatesTokenCount":59,"totalTokenCount":221,"candidatesTokensDetails":[{"modality":"AUDIO","tokenCount":39},{"modality":"TEXT","tokenCount":20}],"thoughtsTokenCount":39}}"#,
            r#"{"serverContent":{"turnComplete":true},"usageMetadata":{"promptTokenCount":123,"responseTokenCount":59,"totalTokenCount":221,"responseTokensDetails":[{"modality":"AUDIO","tokenCount":39},{"modality":"TEXT","tokenCount":20}],"thoughtsTokenCount":39}}"#,
        ),
        // Order, spacing, zero, nesting and quoted names survive.
        (
            "{ \"serverContent\" : {\"outputTranscription\":{\"text\":\"\\\"candidatesTokenCount\\\": 1 é\"}},\n \"usageMetadata\" : { \"candidatesTokensDetails\" : [ ] , \"nested\":{\"candidatesTokenCount\":3},\t\"candidatesTokenCount\" : 0 } , \"other\":{\"candidatesTokenCount\":9}}",
            "{ \"serverContent\" : {\"outputTranscription\":{\"text\":\"\\\"candidatesTokenCount\\\": 1 é\"}},\n \"usageMetadata\" : { \"responseTokensDetails\" : [ ] , \"nested\":{\"candidatesTokenCount\":3},\t\"responseTokenCount\" : 0 } , \"other\":{\"candidatesTokenCount\":9}}",
        ),
        // A Developer name that is already there wins; no duplicate key appears.
        (
            r#"{"usageMetadata":{"candidatesTokenCount":2,"responseTokenCount":2,"candidatesTokensDetails":[]}}"#,
            r#"{"usageMetadata":{"candidatesTokenCount":2,"responseTokenCount":2,"responseTokensDetails":[]}}"#,
        ),
    ];
    let unchanged = [
        r#"{"serverContent":{"modelTurn":{"parts":[{"inlineData":{"mimeType":"audio/pcm;rate=24000","data":"AAAA"}}]}}}"#,
        r#"{"serverContent":{"outputTranscription":{"text":"usageMetadata candidatesTokenCount"}}}"#,
        r#"{"usageMetadata":{"promptTokenCount":3,"responseTokenCount":1}}"#,
        r#"{"usageMetadata":{"candidatesTokenCount":"#,
        r#"[{"usageMetadata":{"candidatesTokenCount":1}}]"#,
        "candidatesTokenCount",
    ];
    let provider = LiveProvider::bind().await;
    let proxy = LiveProxy::start(upstream(provider.base_url(), &[]), |_| {}).await;
    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    let (mut socket, _, _) = provider.accept().await;

    let mut frames = Vec::new();
    for (sent, expected) in cases
        .iter()
        .copied()
        .chain(unchanged.map(|frame| (frame, frame)))
    {
        frames.push((
            UpstreamMessage::Text(sent.into()),
            UpstreamMessage::Text(expected.into()),
        ));
        frames.push((
            UpstreamMessage::Binary(Bytes::from_static(sent.as_bytes())),
            UpstreamMessage::Binary(Bytes::from_static(expected.as_bytes())),
        ));
    }
    let invalid = UpstreamMessage::Binary(Bytes::from_static(b"\xffcandidatesTokenCount\0"));
    frames.push((invalid.clone(), invalid));
    for (sent, expected) in frames {
        socket.send(sent).await.unwrap();
        assert_eq!(next(&mut client).await, expected);
    }
}

/// Everything the proxy sends before the closing handshake ends.
async fn local_close(client: &mut ClientSocket) -> (u16, String) {
    let close = next_close(client).await;
    assert!(!close.1.is_empty() && close.1.len() <= 123, "{close:?}");
    close
}

#[tokio::test]
async fn live_local_failures_close_with_documented_codes_before_any_message() {
    // Both SDKs read the first frame as the setup answer, so it must be the close.
    for (status, code) in [
        ("400 Bad Request", 1007),
        ("403 Forbidden", 1008),
        ("429 Too Many Requests", 1011),
        ("503 Service Unavailable", 1011),
    ] {
        let provider = LiveProvider::bind().await;
        let mut proxy = LiveProxy::start(upstream(provider.base_url(), &[]), |_| {}).await;
        let mut client = proxy.connect().await;
        client.send(setup()).await.unwrap();
        provider.refuse(status).await;
        assert_eq!(local_close(&mut client).await.0, code, "{status}");
        proxy.finished_events().await;
    }

    let provider = LiveProvider::bind().await;
    let proxy = LiveProxy::start(upstream(provider.base_url(), &[]), |_| {}).await;
    let mut client = proxy.connect().await;
    client
        .send(UpstreamMessage::Text(r#"{"setup":{}}"#.into()))
        .await
        .unwrap();
    let (code, reason) = local_close(&mut client).await;
    assert_eq!(code, 1007);
    assert!(reason.contains("model"), "{reason}");
    provider.assert_no_pending_connection();
}

#[tokio::test]
async fn live_lost_provider_and_forced_drain_close_with_1011() {
    for forced_drain in [false, true] {
        let provider = LiveProvider::bind().await;
        let mut proxy = LiveProxy::start(upstream(provider.base_url(), &[]), |_| {}).await;
        let mut client = proxy.connect().await;
        client.send(setup()).await.unwrap();
        let (mut socket, _, _) = provider.accept().await;
        socket.send(setup_complete()).await.unwrap();
        assert_eq!(next(&mut client).await, setup_complete());
        // Unread client data must not turn the close into a connection reset.
        for _ in 0..8 {
            client
                .send(UpstreamMessage::Binary(vec![0; 1024].into()))
                .await
                .unwrap();
        }
        if forced_drain {
            proxy.drain.trigger();
            proxy.drain.mark_force_closed();
        } else {
            drop(socket);
        }
        assert_eq!(local_close(&mut client).await.0, 1011);
        proxy.finished_events().await;
    }
}

#[tokio::test]
async fn live_setup_wait_is_absolute_and_ends_one_request() {
    let provider = LiveProvider::bind().await;
    let mut proxy = LiveProxy::start(upstream(provider.base_url(), &[]), |_| {}).await;
    let mut client = proxy.connect().await;
    // Pings keep the socket busy without moving the deadline.
    for _ in 0..2 {
        sync(&mut client).await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(16)).await;
        tokio::time::resume();
    }
    assert_eq!(local_close(&mut client).await.0, 1008);
    proxy.finished_events().await;
    while client.next().await.is_some_and(|frame| frame.is_ok()) {}
    assert!(matches!(
        proxy.events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    provider.assert_no_pending_connection();
}

#[tokio::test]
async fn live_connections_without_setup_are_bounded() {
    let provider = LiveProvider::bind().await;
    let mut state = websocket_test_state(
        vec![upstream(provider.base_url(), &[])],
        TerminalStrategy::FirstPick,
        DrainController::new(),
        Arc::new(LocationSigners::default()),
        Arc::new(FixtureKeyStore),
        vec!["*".to_owned()],
    )
    .await;
    let bus = Arc::new(cc_lb_control::InMemoryBus::new());
    let mut events = bus.subscribe_lifecycle();
    let lifecycle = Arc::try_unwrap(state.lifecycle)
        .unwrap_or_else(|_| panic!("private fixture lifecycle has one owner"));
    state.lifecycle = Arc::new(lifecycle.with_event_bus(bus));
    let pending = crate::app::realtime_websocket::PendingLiveSetups::new(1);
    let router = crate::app::proxy_router::proxy_router_with_live_setups(state, 30, pending);
    let (address, task) = spawn_proxy_router(router).await;
    let request = || {
        let mut request = websocket_request(address);
        *request.uri_mut() = format!(
            "ws://{address}/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent"
        )
        .parse()
        .unwrap();
        request
    };

    let (mut waiting, _) = connect_async(request()).await.unwrap();
    let error = connect_async(request())
        .await
        .expect_err("the second waiting connection is refused");
    let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
        panic!("HTTP rejection expected");
    };
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    let body: Value = serde_json::from_slice(response.body().as_ref().unwrap()).unwrap();
    assert_eq!(body["error"]["type"], "too_many_pending_setups");
    let refused = std::iter::from_fn(|| events.try_recv().ok())
        .filter(|event| {
            matches!(
                event,
                LifecycleEvent::RequestTerminated {
                    client_status: 429,
                    ..
                }
            )
        })
        .count();
    assert_eq!(refused, 1);

    // A setup message frees the place while its session stays open.
    waiting.send(setup()).await.unwrap();
    let _socket = provider.accept().await;
    let (mut next_client, _) = connect_async(request()).await.unwrap();
    // So does leaving without one.
    next_client.close(None).await.unwrap();
    while next_client.next().await.is_some_and(|frame| frame.is_ok()) {}
    connect_async(request()).await.unwrap();
    task.abort();
}

/// Floods `writer` while the peer never reads, until no more bytes fit
/// anywhere. Every frame the peer sends meanwhile must still arrive.
async fn stall<W, P>(
    writer: tokio_tungstenite::WebSocketStream<W>,
    peer: &mut tokio_tungstenite::WebSocketStream<P>,
) -> (
    futures_util::stream::SplitStream<tokio_tungstenite::WebSocketStream<W>>,
    JoinHandle<()>,
)
where
    W: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    P: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut sink, mut stream) = writer.split();
    let written = Arc::new(AtomicU64::new(0));
    let progress = Arc::clone(&written);
    let flood = tokio::spawn(async move {
        let frame = Bytes::from(vec![0; 256 * 1024]);
        while sink
            .send(UpstreamMessage::Binary(frame.clone()))
            .await
            .is_ok()
        {
            progress.fetch_add(1, Ordering::SeqCst);
        }
    });
    let (mut rounds, mut last, mut unchanged) = (0_u64, 0, 0);
    while last == 0 || unchanged < 500 {
        let frame = UpstreamMessage::Text(rounds.to_string().into());
        peer.send(frame.clone()).await.unwrap();
        let received = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("a stalled write must not stop the other direction")
            .unwrap()
            .unwrap();
        assert_eq!(received, frame);
        rounds += 1;
        let now = written.load(Ordering::SeqCst);
        unchanged = if now == last { unchanged + 1 } else { 0 };
        last = now;
    }
    (stream, flood)
}

#[tokio::test]
async fn live_stalled_write_keeps_the_other_direction_and_ends_at_the_deadline() {
    for stalled_provider in [true, false] {
        let provider = LiveProvider::bind().await;
        let mut proxy = LiveProxy::start(upstream(provider.base_url(), &[]), |_| {}).await;
        let mut client = proxy.connect().await;
        client.send(setup()).await.unwrap();
        let (mut socket, _, _) = provider.accept().await;
        socket.send(setup_complete()).await.unwrap();
        assert_eq!(next(&mut client).await, setup_complete());

        let expire = || async {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(180)).await;
            tokio::time::resume();
        };
        if stalled_provider {
            let (mut client, flood) = stall(client, &mut socket).await;
            expire().await;
            let close = tokio::time::timeout(Duration::from_secs(5), client.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let UpstreamMessage::Close(Some(close)) = close else {
                panic!("close frame expected, got {close:?}");
            };
            assert_eq!(u16::from(close.code), 1011);
            proxy.finished_events().await;
            flood.abort();
        } else {
            let (_socket, flood) = stall(socket, &mut client).await;
            expire().await;
            proxy.finished_events().await;
            flood.abort();
        }
    }
}

#[tokio::test]
async fn live_forced_drain_interrupts_a_stalled_write() {
    let provider = LiveProvider::bind().await;
    let mut proxy = LiveProxy::start(upstream(provider.base_url(), &[]), |_| {}).await;
    let mut client = proxy.connect().await;
    client.send(setup()).await.unwrap();
    let (mut socket, _, _) = provider.accept().await;
    let (_client, flood) = stall(client, &mut socket).await;
    proxy.drain.trigger();
    proxy.drain.mark_force_closed();
    proxy.finished_events().await;
    assert!(!proxy.drain.await_drained(Duration::from_secs(5)).await);
    flood.abort();
}

/// Every ending reaches a client that is still streaming, even when the client
/// reads only after the session is over.
#[tokio::test]
async fn qa_loc_live_ending_survives_unread_client_frames() {
    #[derive(Debug, Clone, Copy)]
    enum Ending {
        InvalidSetup,
        RefusedHandshake,
        RefusedSecondHandshake,
        ProviderClose,
    }
    for ending in [
        Ending::InvalidSetup,
        Ending::RefusedHandshake,
        Ending::RefusedSecondHandshake,
        Ending::ProviderClose,
    ] {
        for _ in 0..10 {
            let provider = LiveProvider::bind().await;
            let fallbacks: &[&str] = match ending {
                Ending::RefusedSecondHandshake => &["us"],
                _ => &[],
            };
            let mut proxy =
                LiveProxy::start(upstream(provider.base_url(), fallbacks), |_| {}).await;
            let mut client = proxy.connect().await;
            client
                .feed(match ending {
                    Ending::InvalidSetup => UpstreamMessage::Text(r#"{"setup":{}}"#.into()),
                    _ => setup(),
                })
                .await
                .unwrap();
            for _ in 0..64 {
                client
                    .feed(UpstreamMessage::Binary(vec![b'a'; 1024].into()))
                    .await
                    .unwrap();
            }
            client.flush().await.unwrap();

            match ending {
                Ending::InvalidSetup => {}
                Ending::RefusedHandshake => provider.refuse("403 Forbidden").await,
                Ending::RefusedSecondHandshake => {
                    let (mut socket, _, _) = provider.accept().await;
                    socket
                        .send(close(1008, &rejection("global")))
                        .await
                        .unwrap();
                    provider.refuse("403 Forbidden").await;
                }
                Ending::ProviderClose => {
                    let (mut socket, _, _) = provider.accept().await;
                    socket.send(close(1011, "session ended")).await.unwrap();
                }
            }
            proxy.finished_events().await;

            let expected = match ending {
                Ending::ProviderClose => {
                    assert_eq!(
                        next_close(&mut client).await,
                        (1011, "session ended".to_owned())
                    );
                    continue;
                }
                Ending::InvalidSetup => (1007, "realtime WebSocket requests require a model"),
                _ => (1008, "provider WebSocket handshake rejected"),
            };
            let (code, reason) = local_close(&mut client).await;
            assert_eq!((code, reason.as_str()), expected, "{ending:?}");
            // The client has not closed yet, but nothing waits for it.
            assert_eq!(proxy.drain.in_flight(), 0, "{ending:?}");
        }
    }
}

/// A conversational model, unlike [`MODEL`].
const CHAT_MODEL: &str = "gemini-3.8-live";
const VERTEX_NAME: &str =
    "projects/project-123/locations/global/publishers/google/models/gemini-3.8-live";

use cc_lb_storage_api::principal::LimitKind;

fn chat_setup(model: &str, fields: &str) -> UpstreamMessage {
    UpstreamMessage::Text(format!(r#"{{"setup":{{"model":"{model}"{fields}}}}}"#).into())
}

/// One client text turn that asks for an answer.
fn text_turn(text: &str) -> UpstreamMessage {
    UpstreamMessage::Text(
        format!(
            r#"{{"clientContent":{{"turns":[{{"role":"user","parts":[{{"text":"{text}"}}]}}],"turnComplete":true}}}}"#
        )
        .into(),
    )
}

fn model_text(text: &str) -> UpstreamMessage {
    UpstreamMessage::Text(
        format!(r#"{{"serverContent":{{"modelTurn":{{"parts":[{{"text":"{text}"}}]}}}}}}"#).into(),
    )
}

fn turn_report(input: u64, output: u64) -> UpstreamMessage {
    UpstreamMessage::Text(
        format!(
            r#"{{"serverContent":{{"turnComplete":true}},"usageMetadata":{{"promptTokenCount":{input},"responseTokenCount":{output},"totalTokenCount":{}}}}}"#,
            input + output
        )
        .into(),
    )
}

fn limited_lifecycle(lifecycle: Lifecycle) -> Lifecycle {
    with_static_limit_subject(
        lifecycle,
        LimitEngine::new(
            Arc::new(KeyConcurrencyManager::new()),
            Arc::new(cc_lb_clock::SystemClock),
        ),
        TEST_PRINCIPAL.to_owned(),
        TEST_KEY.key_id.clone(),
        TEST_KEY.record.clone(),
    )
}

async fn limited_proxy(provider: &LiveProvider, kind: LimitKind, cap: i64) -> LiveProxy {
    LiveProxy::start_with(
        upstream(provider.base_url(), &[]),
        limited_lifecycle,
        |state| set_limit(state, kind, cap),
    )
    .await
}

/// Sends `setup` and completes it on both sides.
async fn open_session(
    provider: &LiveProvider,
    client: &mut ClientSocket,
    setup: UpstreamMessage,
) -> ProviderSocket {
    client.send(setup).await.unwrap();
    let (mut socket, _) = provider.accept_socket().await;
    assert!(next(&mut socket).await.is_text());
    socket.send(setup_complete()).await.unwrap();
    assert_eq!(next(client).await, setup_complete());
    socket
}

/// The next frame that is not the answer to a ping. cc-lb and the provider each
/// answer one, whenever they next write.
async fn next_after_pongs(client: &mut ClientSocket) -> UpstreamMessage {
    loop {
        let frame = next(client).await;
        if !frame.is_pong() {
            return frame;
        }
    }
}

/// The provider connection ends without another data frame.
async fn assert_no_more_data(socket: &mut ProviderSocket) {
    let rest = async {
        while let Some(Ok(frame)) = socket.next().await {
            assert!(!frame.is_text() && !frame.is_binary(), "sent {frame:?}");
        }
    };
    tokio::time::timeout(Duration::from_secs(5), rest)
        .await
        .expect("the provider connection ends");
}

impl LiveProxy {
    /// Limit rejections of the next request that terminates, and its status.
    async fn rejections(&mut self) -> (usize, u16) {
        let mut rejected = 0;
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), self.events.recv())
                .await
                .expect("the session terminates")
                .unwrap();
            match event {
                LifecycleEvent::LimitDecision {
                    decision: cc_lb_lifecycle::LimitDecisionKind::Rejected { .. },
                    ..
                } => rejected += 1,
                LifecycleEvent::RequestTerminated { client_status, .. } => {
                    return (rejected, client_status);
                }
                _ => {}
            }
        }
    }
}

#[tokio::test]
async fn live_full_window_refuses_only_the_next_content_frame() {
    let provider = LiveProvider::bind().await;
    let mut proxy = limited_proxy(&provider, LimitKind::OutputTokens, 100).await;
    let mut client = proxy.connect().await;
    let mut socket = open_session(&provider, &mut client, chat_setup(CHAT_MODEL, "")).await;

    client.send(text_turn("hi")).await.unwrap();
    assert_eq!(next(&mut socket).await, text_turn("hi"));
    socket.send(turn_report(5, 100)).await.unwrap();
    assert_eq!(next(&mut client).await, turn_report(5, 100));

    // The window is full, and the session is silent for ten minutes.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(600)).await;
    tokio::time::resume();
    let ping = UpstreamMessage::Ping(Bytes::from_static(b"idle"));
    client.send(ping.clone()).await.unwrap();
    assert_eq!(next(&mut socket).await, ping);
    let notice = UpstreamMessage::Text(r#"{"goAway":{"timeLeft":"50s"}}"#.into());
    socket.send(notice.clone()).await.unwrap();
    assert_eq!(next_after_pongs(&mut client).await, notice);

    client.send(text_turn("more")).await.unwrap();
    let UpstreamMessage::Close(Some(close)) = next_after_pongs(&mut client).await else {
        panic!("the session closes");
    };
    assert_eq!(u16::from(close.code), 1011);
    assert!(!close.reason.is_empty());
    assert_no_more_data(&mut socket).await;
    assert_eq!(proxy.rejections().await, (1, 101));
}

#[tokio::test]
async fn live_provider_frame_that_exceeds_a_limit_arrives_before_the_close() {
    let provider = LiveProvider::bind().await;
    let mut proxy = limited_proxy(&provider, LimitKind::OutputTokens, 10).await;
    let mut client = proxy.connect().await;
    let mut socket = open_session(&provider, &mut client, chat_setup(CHAT_MODEL, "")).await;
    client.send(text_turn("hi")).await.unwrap();
    next(&mut socket).await;

    let answer = model_text(&"a".repeat(400));
    socket.send(answer.clone()).await.unwrap();
    socket.send(model_text("later")).await.unwrap();
    assert_eq!(next(&mut client).await, answer);
    assert_eq!(local_close(&mut client).await.0, 1011);
    assert_no_more_data(&mut socket).await;
    assert_eq!(proxy.rejections().await, (1, 101));
}

#[tokio::test]
async fn live_limit_close_waits_for_the_handle_in_the_last_frame() {
    let store = OwnerStore::new().await;
    let provider = LiveProvider::bind().await;
    let record = store.add(upstream(provider.base_url(), &[])).await;
    let bindings = Arc::clone(&store);
    let proxy = LiveProxy::start_full(
        vec![record],
        Arc::new(FixtureKeyStore),
        |lifecycle| limited_lifecycle(lifecycle).with_upstream_affinity_store(bindings),
        |state| set_limit(state, LimitKind::OutputTokens, 10),
    )
    .await;
    let mut client = proxy.connect().await;
    let setup = chat_setup(CHAT_MODEL, r#","sessionResumption":{}"#);
    let mut socket = open_session(&provider, &mut client, setup).await;
    client.send(text_turn("hi")).await.unwrap();
    next(&mut socket).await;

    let held = store.binding.lock().await;
    let calls = store.calls.load(Ordering::SeqCst);
    let last = UpstreamMessage::Text(
        format!(
            r#"{{"sessionResumptionUpdate":{{"newHandle":"last","resumable":true}},"serverContent":{{"modelTurn":{{"parts":[{{"text":"{}"}}]}}}}}}"#,
            "a".repeat(400)
        )
        .into(),
    );
    socket.send(last.clone()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.calls.load(Ordering::SeqCst) == calls {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the handle is bound before delivery");
    // The session is over, so nothing more is read from the client.
    client.send(text_turn("late")).await.unwrap();
    assert!(client.next().now_or_never().is_none());
    drop(held);
    assert_eq!(next(&mut client).await, last);
    assert_eq!(local_close(&mut client).await.0, 1011);
    assert_no_more_data(&mut socket).await;
}

#[tokio::test]
async fn live_sent_input_stays_charged_when_the_client_disappears() {
    // An admission holds 4,000 input tokens.
    const CAP: i64 = 12_000;
    let long = "a".repeat(40_000);
    for charged in [false, true] {
        let provider = LiveProvider::bind().await;
        let mut proxy = limited_proxy(&provider, LimitKind::InputTokens, CAP).await;
        let mut client = proxy.connect().await;
        let mut socket = open_session(&provider, &mut client, chat_setup(CHAT_MODEL, "")).await;
        if charged {
            client.send(text_turn(&long)).await.unwrap();
            assert_eq!(next(&mut socket).await, text_turn(&long));
        }
        drop(client);
        assert_no_more_data(&mut socket).await;
        proxy.finished_events().await;

        let mut next_client = proxy.connect().await;
        if charged {
            next_client.send(chat_setup(CHAT_MODEL, "")).await.unwrap();
            assert_eq!(local_close(&mut next_client).await.0, 1011);
            provider.assert_no_pending_connection();
        } else {
            open_session(&provider, &mut next_client, chat_setup(CHAT_MODEL, "")).await;
        }
    }
}

#[tokio::test]
async fn live_requested_output_over_the_limit_closes_with_1007_before_any_dial() {
    let provider = LiveProvider::bind().await;
    let mut proxy = limited_proxy(&provider, LimitKind::OutputTokens, 1_000).await;
    let setup = |max: u32| {
        chat_setup(
            CHAT_MODEL,
            &format!(r#","generationConfig":{{"maxOutputTokens":{max}}}"#),
        )
    };
    let mut client = proxy.connect().await;
    client.send(setup(2_000)).await.unwrap();
    assert_eq!(local_close(&mut client).await.0, 1007);
    provider.assert_no_pending_connection();
    proxy.finished_events().await;

    let mut client = proxy.connect().await;
    open_session(&provider, &mut client, setup(512)).await;
}

#[tokio::test]
async fn live_keys_without_token_limits_relay_every_byte() {
    let provider = LiveProvider::bind().await;
    for limited in [false, true] {
        let proxy = if limited {
            limited_proxy(&provider, LimitKind::Requests, 5).await
        } else {
            LiveProxy::start(upstream(provider.base_url(), &[]), |_| {}).await
        };
        let mut client = proxy.connect().await;
        let mut socket = open_session(&provider, &mut client, chat_setup(CHAT_MODEL, "")).await;
        for frame in [
            text_turn(&"a".repeat(40_000)),
            UpstreamMessage::Text("not json".into()),
            UpstreamMessage::Binary(Bytes::from_static(b"\xff\0")),
            UpstreamMessage::Text(r#"{ "realtimeInput" : { "audioStreamEnd" : true } }"#.into()),
        ] {
            client.send(frame.clone()).await.unwrap();
            assert_eq!(next(&mut socket).await, frame);
        }
        socket
            .send(turn_report(1_000_000, 1_000_000))
            .await
            .unwrap();
        next(&mut client).await;
        client.send(text_turn("more")).await.unwrap();
        assert_eq!(next(&mut socket).await, text_turn("more"));
    }
}

#[tokio::test]
async fn live_file_lookup_holds_only_its_own_frame() {
    use cc_lb_storage_api::{UpstreamAffinityBinding, UpstreamAffinityKey, UpstreamAffinityKind};
    use sha2::Digest as _;

    let store = OwnerStore::new().await;
    let provider = LiveProvider::bind().await;
    let mut records = Vec::new();
    for id in [1, 2] {
        let mut record = upstream(provider.base_url(), &[]);
        record.id = Uuid::from_u128(id);
        record.name = format!("live-{id}");
        records.push(store.add(record).await);
    }
    let owner_epoch = cc_lb_storage_api::UpstreamAffinityStore::read_upstream_owner_epoch(
        &*store,
        records[1].id,
        records[1].revision,
    )
    .await
    .unwrap()
    .unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    cc_lb_storage_api::UpstreamAffinityStore::bind_upstream_affinities(
        &*store,
        &[UpstreamAffinityBinding {
            key: UpstreamAffinityKey {
                principal_id: TEST_PRINCIPAL.to_owned(),
                provider: "gemini".to_owned(),
                kind: UpstreamAffinityKind::GeminiFileId,
                value_sha256: sha2::Sha256::digest(b"files/other").into(),
            },
            upstream_id: records[1].id,
            owner_epoch,
            observed_at_unix_secs: now,
            expires_at_unix_secs: None,
        }],
        now,
        3600,
    )
    .await
    .unwrap();

    let proxy = store.replica(&records).await;
    let mut client = proxy.connect().await;
    let mut socket = open_session(&provider, &mut client, chat_setup(CHAT_MODEL, "")).await;
    let file_turn = |name: &str| {
        UpstreamMessage::Text(
            format!(
                r#"{{"clientContent":{{"turns":[{{"parts":[{{"fileData":{{"fileUri":"{name}"}}}}]}}]}}}}"#
            )
            .into(),
        )
    };
    for (name, owned_elsewhere) in [("files/unknown", false), ("files/other", true)] {
        let held = store.lookup.lock().await;
        let calls = store.calls.load(Ordering::SeqCst);
        client.send(file_turn(name)).await.unwrap();
        client.send(text_turn("after")).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while store.calls.load(Ordering::SeqCst) == calls {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the owner is looked up");
        for index in 0..3 {
            let frame = model_text(&index.to_string());
            socket.send(frame.clone()).await.unwrap();
            assert_eq!(next(&mut client).await, frame);
        }
        assert!(socket.next().now_or_never().is_none(), "{name} is held");
        drop(held);
        if owned_elsewhere {
            assert_eq!(local_close(&mut client).await, owner_unavailable());
            assert_no_more_data(&mut socket).await;
        } else {
            assert_eq!(next(&mut socket).await, file_turn(name));
            assert_eq!(next(&mut socket).await, text_turn("after"));
        }
    }
}

#[tokio::test]
async fn live_vertex_address_keeps_vertex_names_in_both_directions() {
    let provider = LiveProvider::bind().await;
    let proxy = LiveProxy::start(upstream(provider.base_url(), &["us"]), |_| {}).await;
    for (path, model, location) in [
        (VERTEX_PATH, VERTEX_NAME.to_owned(), "global"),
        (VERTEX_BETA_PATH, VERTEX_NAME.replace("global", "us"), "us"),
        (
            VERTEX_BETA_PATH,
            format!("publishers/google/models/{CHAT_MODEL}"),
            "global",
        ),
        (VERTEX_PATH, format!("models/{CHAT_MODEL}"), "global"),
    ] {
        let mut client = proxy.connect_at(path).await;
        client.send(chat_setup(&model, "")).await.unwrap();
        let (mut socket, _) = provider.accept_socket().await;
        let expected = chat_setup(&VERTEX_NAME.replace("global", location), "");
        assert_eq!(next(&mut socket).await, expected, "{path} {model}");
        let report = UpstreamMessage::Binary(Bytes::from_static(
            br#"{"setupComplete":{},"usageMetadata":{"promptTokenCount":1,"candidatesTokenCount":2,"totalTokenCount":3}}"#,
        ));
        socket.send(report.clone()).await.unwrap();
        assert_eq!(next(&mut client).await, report);
        client.close(None).await.unwrap();
        while socket.next().await.is_some_and(|frame| frame.is_ok()) {}
    }
}

#[tokio::test]
async fn live_vertex_address_never_leaves_the_named_project_and_location() {
    let provider = LiveProvider::bind().await;
    let proxy = LiveProxy::start(upstream(provider.base_url(), &["us"]), |_| {}).await;
    for model in [
        VERTEX_NAME.replace("project-123", "project-456"),
        VERTEX_NAME.replace("global", "eu"),
    ] {
        let mut client = proxy.connect_at(VERTEX_PATH).await;
        client.send(chat_setup(&model, "")).await.unwrap();
        assert_eq!(local_close(&mut client).await.0, 1008, "{model}");
    }
    // Only a Vertex client may name a publisher resource.
    let mut client = proxy.connect().await;
    client.send(chat_setup(VERTEX_NAME, "")).await.unwrap();
    assert_eq!(local_close(&mut client).await.0, 1007);
    provider.assert_no_pending_connection();

    // A rejected location is final, although `us` is also configured.
    let mut client = proxy.connect_at(VERTEX_PATH).await;
    client.send(chat_setup(VERTEX_NAME, "")).await.unwrap();
    let (mut socket, _) = provider.accept_socket().await;
    next(&mut socket).await;
    let reason = rejection("global").replace(MODEL, CHAT_MODEL);
    socket.send(close(1008, &reason)).await.unwrap();
    assert_eq!(next_close(&mut client).await, (1008, reason));
    provider.assert_no_pending_connection();
}

#[tokio::test]
async fn live_vertex_address_authenticates_and_needs_a_vertex_upstream_before_upgrade() {
    let provider = LiveProvider::bind().await;
    let mut gemini = upstream(provider.base_url(), &[]);
    gemini.kind = UpstreamKind::GeminiApiKey;
    gemini.vertex = None;
    let proxy = LiveProxy::start(gemini, |_| {}).await;
    let keyless = |path: &str| {
        let mut request = proxy.request(path);
        request.headers_mut().remove("x-api-key");
        request
    };
    let mut google_token = keyless(VERTEX_PATH);
    google_token.headers_mut().insert(
        "authorization",
        HeaderValue::from_static("Bearer ya29.google-token"),
    );
    for (request, expected) in [
        (keyless(VERTEX_PATH), StatusCode::UNAUTHORIZED),
        (keyless(VERTEX_BETA_PATH), StatusCode::UNAUTHORIZED),
        (google_token, StatusCode::UNAUTHORIZED),
        (proxy.request(VERTEX_PATH), StatusCode::SERVICE_UNAVAILABLE),
        (
            proxy.request(&VERTEX_PATH.replace(".v1.", ".v2.")),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let error = connect_async(request).await.expect_err("no upgrade");
        let tokio_tungstenite::tungstenite::Error::Http(response) = error else {
            panic!("HTTP rejection expected, got {error:?}");
        };
        assert_eq!(response.status(), expected);
    }
    provider.assert_no_pending_connection();
}

/// Replaces every setup with a fixed one.
struct SetupReplacingDialect {
    native: Arc<dyn cc_lb_upstream::UpstreamDialect>,
    setup: Bytes,
}

impl cc_lb_upstream::UpstreamDialect for SetupReplacingDialect {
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

impl cc_lb_upstream::RealtimeFrameTransformHook for SetupReplacingDialect {
    fn transform_realtime_frame(
        &self,
        request: cc_lb_upstream::TransformRealtimeFrameRequest,
    ) -> Result<cc_lb_upstream::TransformRealtimeFrameResult, cc_lb_upstream::ResponseTransformError>
    {
        Ok(
            if request.direction == cc_lb_upstream::RealtimeFrameDirection::Setup {
                cc_lb_upstream::TransformRealtimeFrameResult::Replace {
                    kind: cc_lb_upstream::RealtimeFrameKind::Json,
                    payload: self.setup.clone(),
                }
            } else {
                cc_lb_upstream::TransformRealtimeFrameResult::Unchanged
            },
        )
    }
}

#[tokio::test]
async fn live_plugin_setup_is_admitted_again_before_it_is_sent() {
    let max = |tokens: u32| {
        chat_setup(
            &format!("models/{CHAT_MODEL}"),
            &format!(r#","generationConfig":{{"maxOutputTokens":{tokens}}}"#),
        )
    };
    for (replacement, expected) in [
        (max(900), None),
        (max(2_000), Some(1007)),
        (chat_setup("models/gemini-other-live", ""), Some(1011)),
    ] {
        let provider = LiveProvider::bind().await;
        let record = upstream(provider.base_url(), &[]);
        let dialect: Arc<dyn cc_lb_upstream::UpstreamDialect> = Arc::new(SetupReplacingDialect {
            native: cc_lb_engine::lifecycle::native_route_dialect(&record),
            setup: Bytes::from(replacement.to_text().unwrap().to_owned()),
        });
        let proxy = LiveProxy::start_with(record, limited_lifecycle, |state| {
            let limit = cc_lb_storage_api::principal::Limit {
                kind: LimitKind::OutputTokens,
                window_secs: 3600,
                cap_micros: 1_000,
            };
            let view = state.dynamic_view.load();
            let pipeline = RouterPipelineCache {
                user_filters: Vec::new(),
                terminal: TerminalStrategy::FirstPick,
                instantiation_error: None,
                provider_filters: None,
            };
            let principals = PrincipalView::for_tests(
                TEST_PRINCIPAL,
                true,
                vec!["*".to_owned()],
                vec![limit],
                HashMap::from([(
                    TEST_PRINCIPAL.to_owned(),
                    (
                        Some(Arc::new(pipeline)),
                        DialectCache::PerUpstream(HashMap::from([(Uuid::from_u128(1), dialect)])),
                    ),
                )]),
            );
            state.dynamic_view.store(
                cc_lb_control::DynamicViewBuilder::from_view(&view)
                    .principal_view(Arc::new(principals))
                    .build(),
            );
        })
        .await;
        let mut client = proxy.connect().await;
        client.send(max(512)).await.unwrap();
        let (mut socket, _) = provider.accept_socket().await;
        match expected {
            None => {
                let sent: Value =
                    serde_json::from_slice(&next(&mut socket).await.into_data()).unwrap();
                assert_eq!(sent["setup"]["generationConfig"]["maxOutputTokens"], 900);
            }
            Some(code) => {
                assert_eq!(local_close(&mut client).await.0, code);
                assert_no_more_data(&mut socket).await;
            }
        }
    }
}
