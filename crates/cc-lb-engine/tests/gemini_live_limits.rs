//! Token limits of Gemini Live sessions, from the setup message to the close.

use std::collections::HashMap;
use std::future::Future as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use bytes::Bytes;
use cc_lb_clock::TestClock;
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::limit_engine::{
    LimitEngine, Reservation, spawn_reservation_ttl_sweeper_with_max_ttl,
};
use cc_lb_control::api_keys::principal_view::{DialectCache, PrincipalView};
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder, InMemoryBus, RequestEventBus as _};
use cc_lb_domain::{VertexTarget, VertexUpstreamConfig};
use cc_lb_engine::realtime_websocket::{
    RealtimeStreamMetrics, RealtimeUsage, RealtimeWebSocketDiagnostics, RealtimeWebSocketKind,
    RealtimeWebSocketSession, RealtimeWebSocketTarget, RealtimeWebSocketTermination, SendGate as _,
};
use cc_lb_engine::responses_websocket::WebSocketError;
use cc_lb_engine::{ApiKeyAwareSignerFactory, Authenticated, Lifecycle, LifecycleConfig};
use cc_lb_lifecycle::{LifecycleEvent, LimitDecisionKind, TerminationReason};
use cc_lb_storage_api::StoredApiKeyRecord;
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_upstream::{Signer, SignerError, SignerFactory};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::common::{
    DispatchMode, MockDispatch, PassthroughDialect, TestAuthn, TestState, managed_api_key,
    with_static_limit_subject,
};

const DEVELOPER: &str =
    "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
const VERTEX: &str = "/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent";
const GEMINI: RealtimeWebSocketKind = RealtimeWebSocketKind::Gemini;
const PRINCIPAL: &str = "principal-test";

/// Signs for every Vertex location alike.
struct AnyLocation(TestAuthn);

impl ApiKeyAwareSignerFactory for AnyLocation {
    fn with_router_choice(&self, name: String) -> Arc<dyn SignerFactory> {
        Arc::new(AnyLocationSigner(self.0.with_router_choice(name)))
    }
}

struct AnyLocationSigner(Arc<dyn SignerFactory>);

#[async_trait::async_trait]
impl SignerFactory for AnyLocationSigner {
    async fn build(
        &self,
        upstream: &cc_lb_domain::Upstream,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        self.0.build(upstream).await
    }

    async fn build_for_vertex_location(
        &self,
        upstream: &cc_lb_domain::Upstream,
        _location: &str,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        self.0.build(upstream).await
    }
}

fn developer_record() -> UpstreamRecord {
    UpstreamRecord {
        id: Uuid::from_u128(1),
        name: "gemini-primary".to_owned(),
        kind: UpstreamKind::GeminiApiKey,
        base_url: Some("http://upstream.local/".parse().unwrap()),
        enabled: true,
        revision: 1,
        ..UpstreamRecord::default()
    }
}

fn vertex_record(id: u128, project: &str, location: &str, fallbacks: &[&str]) -> UpstreamRecord {
    UpstreamRecord {
        id: Uuid::from_u128(id),
        name: format!("vertex-{id}"),
        kind: UpstreamKind::VertexCredential,
        enabled: true,
        revision: 1,
        vertex: Some(VertexUpstreamConfig {
            target: VertexTarget::Regional {
                project_id: project.into(),
                location: location.into(),
            },
            api_version: Default::default(),
            fallback_locations: fallbacks.iter().map(|name| Box::from(*name)).collect(),
        }),
        ..UpstreamRecord::default()
    }
}

fn limit(kind: LimitKind, cap_micros: i64) -> Limit {
    Limit {
        kind,
        window_secs: 60,
        cap_micros,
    }
}

struct Proxy {
    lifecycle: Lifecycle,
    engine: Arc<LimitEngine>,
    clock: Arc<TestClock>,
    view: Arc<PrincipalView>,
    key: StoredApiKeyRecord,
    headers: http::HeaderMap,
    auth: Authenticated,
    bus: Arc<InMemoryBus>,
}

impl Proxy {
    async fn new(limits: Vec<Limit>) -> Self {
        Self::with(
            limits,
            vec![developer_record()],
            DialectCache::Inherit,
            true,
        )
        .await
    }

    async fn with(
        limits: Vec<Limit>,
        records: Vec<UpstreamRecord>,
        dialect: DialectCache,
        observed: bool,
    ) -> Self {
        let state = TestState::default();
        let view = Arc::new(PrincipalView::for_tests(
            PRINCIPAL,
            true,
            vec!["*".to_owned()],
            limits,
            HashMap::from([(PRINCIPAL.to_owned(), (None, dialect))]),
        ));
        let authn = TestAuthn::with_principal_view(state.clone(), Arc::clone(&view));
        let clock = Arc::new(TestClock::new_at_secs(1_800_000_000));
        let engine = LimitEngine::new(Arc::new(KeyConcurrencyManager::new()), clock.clone());
        let bus = Arc::new(InMemoryBus::new());
        let dynamic = DynamicViewBuilder::new(0)
            .signer_factory(Arc::new(AnyLocation(authn.clone())))
            .principal_view(Arc::clone(&view))
            .upstream_records(records)
            .build();
        let key = StoredApiKeyRecord {
            key_hash_b64: "live-key".to_owned(),
            ..StoredApiKeyRecord::default()
        };
        let mut lifecycle = with_static_limit_subject(
            Lifecycle::new_with_dynamic_view(
                authn.authn.clone(),
                Arc::new(DynamicViewHolder::new(dynamic)),
                Arc::new(MockDispatch {
                    state,
                    mode: DispatchMode::HeadersOk(http::HeaderMap::new()),
                }),
                LifecycleConfig::default(),
                clock.clone(),
            ),
            Arc::clone(&engine),
            PRINCIPAL.to_owned(),
            "live-key".to_owned(),
            key.clone(),
        );
        if observed {
            lifecycle = lifecycle.with_event_bus(bus.clone());
        }
        let mut headers = http::HeaderMap::new();
        headers.insert("x-api-key", managed_api_key().parse().unwrap());
        let auth = lifecycle.authenticate(&headers).await.expect("known key");
        Self {
            lifecycle,
            engine,
            clock,
            view,
            key,
            headers,
            auth,
            bus,
        }
    }

    async fn prepare(
        &self,
        path: &str,
        setup: Value,
    ) -> Result<RealtimeWebSocketSession, WebSocketError> {
        self.lifecycle
            .prepare_realtime_websocket(
                &self.auth,
                self.lifecycle.begin_realtime_websocket(&self.auth, path),
                GEMINI,
                &self.headers,
                RealtimeWebSocketTarget {
                    path,
                    query: None,
                    model: None,
                    codex_backend: false,
                },
                message(&setup),
            )
            .await
    }

    async fn open(&self) -> RealtimeWebSocketSession {
        self.prepare(DEVELOPER, setup(json!({})))
            .await
            .expect("the session opens")
    }

    fn reserve(&self, output: i64) -> Option<Reservation> {
        self.reserve_tokens(0, output)
    }

    fn reserve_input(&self, input: i64) -> Option<Reservation> {
        self.reserve_tokens(input, 0)
    }

    fn reserve_tokens(&self, input: i64, output: i64) -> Option<Reservation> {
        self.engine
            .reserve(
                &self.view,
                &self.key,
                PRINCIPAL,
                "gemini-live",
                Some(output),
                input,
                Some(0),
            )
            .ok()
    }

    /// Output tokens that the window still admits.
    fn output_left(&self, cap: i64) -> i64 {
        (0..=cap)
            .rev()
            .find(|output| self.reserve(*output).is_some())
            .expect("the window admits an empty request")
    }

    fn send(&self, usage: &mut RealtimeUsage, frame: Value) -> bool {
        usage.stage_client_frame(&self.auth, &message(&frame));
        let approved = usage.approve(Instant::now());
        if approved {
            usage.commit();
        }
        approved
    }
}

fn message(value: &Value) -> Bytes {
    serde_json::to_vec(value).unwrap().into()
}

/// A setup with these generation settings.
fn setup(config: Value) -> Value {
    json!({"setup": {"model": "models/gemini-live", "generationConfig": config}})
}

fn text(value: &str) -> Value {
    json!({"realtimeInput": {"text": value}})
}

fn report(output: u64) -> Value {
    json!({
        "usageMetadata": {"promptTokenCount": 5, "responseTokenCount": output},
        "serverContent": {"turnComplete": true},
    })
}

fn receive(metrics: &mut RealtimeStreamMetrics, usage: &mut RealtimeUsage, frame: Value) {
    metrics.observe_provider_frame_at(GEMINI, &message(&frame), Instant::now(), usage);
}

// QA 24, 25, 26, 36
#[tokio::test]
async fn admission_reads_the_output_cap_and_the_window() {
    let small = Proxy::new(vec![limit(LimitKind::OutputTokens, 100)]).await;
    small.open().await;

    let proxy = Proxy::new(vec![limit(LimitKind::OutputTokens, 1_000)]).await;
    for spelling in ["maxOutputTokens", "max_output_tokens"] {
        let session = proxy
            .prepare(DEVELOPER, setup(json!({spelling: 512})))
            .await;
        assert!(session.is_ok());
        drop(session);
        let error = proxy
            .prepare(DEVELOPER, setup(json!({spelling: 2_000})))
            .await
            .err()
            .expect("more than the key allows");
        assert_eq!((error.status, error.code), (400, "output_cap_exceeded"));
    }

    let full = proxy.reserve(1_000).expect("fills the window");
    let error = proxy
        .prepare(DEVELOPER, setup(json!({})))
        .await
        .err()
        .expect("a full window");
    assert_eq!((error.status, error.code), (429, "limit_rejected"));
    drop(full);
    proxy.open().await;
}

// QA 5, 27
#[tokio::test]
async fn a_session_that_reaches_its_limit_is_recorded_once() {
    for observed in [true, false] {
        let proxy = Proxy::with(
            vec![limit(LimitKind::OutputTokens, 100)],
            vec![developer_record()],
            DialectCache::Inherit,
            observed,
        )
        .await;
        let mut events = proxy.bus.subscribe_lifecycle();
        let mut session = proxy.open().await;
        let mut usage = session.start_usage();
        let mut metrics = RealtimeStreamMetrics::new();
        assert!(proxy.send(&mut usage, text("hello")));
        receive(&mut metrics, &mut usage, report(60));
        assert!(usage.take_limit_rejection().is_none());
        assert!(proxy.send(&mut usage, text("again")));
        receive(&mut metrics, &mut usage, report(50));
        assert!(usage.take_limit_rejection().is_none(), "nothing is owed");
        assert!(!proxy.send(&mut usage, text("more")));
        let error = usage.take_limit_rejection().expect("the window is full");
        assert_eq!((error.status, error.code), (429, "limit_rejected"));

        let usage = usage.settle().await;
        session.finish(
            usage,
            metrics,
            RealtimeWebSocketTermination::LimitReached,
            RealtimeWebSocketDiagnostics::default().with_close(1011, &error.message),
        );
        assert!(proxy.reserve(1).is_none(), "110 of 100 tokens are used");
        proxy.clock.advance_secs(61);
        assert_eq!(proxy.output_left(100), 100, "nothing is held any more");

        let (mut rejected, mut stream_error, mut terminal, mut measured) = (0, None, None, None);
        while let Ok(event) = events.try_recv() {
            match event {
                LifecycleEvent::LimitDecision {
                    decision: LimitDecisionKind::Rejected { status, reason, .. },
                    ..
                } => {
                    assert_eq!((status, reason.as_str()), (429, "limit_rejected"));
                    rejected += 1;
                }
                LifecycleEvent::StreamCompleted { result, .. } => {
                    stream_error = result.err().map(|error| error.error_type);
                }
                LifecycleEvent::UsageObserved { usage, .. } => {
                    measured = Some((usage.input_tokens, usage.output_tokens));
                }
                LifecycleEvent::RequestTerminated {
                    client_status,
                    reason,
                    ..
                } => terminal = Some((client_status, reason)),
                _ => {}
            }
        }
        if observed {
            assert_eq!(rejected, 1);
            assert_eq!(stream_error.as_deref(), Some("limit_rejected"));
            assert_eq!(measured, Some((10, 110)));
            assert_eq!(
                terminal,
                Some((
                    101,
                    TerminationReason::ErrorCode("limit_rejected".to_owned())
                ))
            );
        } else {
            assert_eq!(terminal, None);
        }
    }
}

#[tokio::test]
async fn a_limit_rejection_is_recorded_however_the_connection_ends() {
    for termination in [
        RealtimeWebSocketTermination::DownstreamCancelled,
        RealtimeWebSocketTermination::ProxyRelayError,
        RealtimeWebSocketTermination::ProviderClosed,
    ] {
        let proxy = Proxy::new(vec![limit(LimitKind::OutputTokens, 100)]).await;
        let mut events = proxy.bus.subscribe_lifecycle();
        let mut session = proxy.open().await;
        let mut usage = session.start_usage();
        let mut metrics = RealtimeStreamMetrics::new();
        assert!(proxy.send(&mut usage, text("hello")));
        let answer =
            json!({"serverContent": {"modelTurn": {"parts": [{"text": "word".repeat(101)}]}}});
        receive(&mut metrics, &mut usage, answer);
        assert!(usage.take_limit_rejection().is_some());
        let usage = usage.settle().await;
        session.finish(
            usage,
            metrics,
            termination,
            RealtimeWebSocketDiagnostics::default(),
        );
        let rejected = std::iter::from_fn(|| events.try_recv().ok())
            .filter(|event| {
                matches!(
                    event,
                    LifecycleEvent::LimitDecision {
                        decision: LimitDecisionKind::Rejected { .. },
                        ..
                    }
                )
            })
            .count();
        assert_eq!(rejected, 1, "{termination:?}");
    }
}

// QA 12, 13
/// The sweeper frees what a crashed request left behind. A running session
/// settles by itself, however short the configured idle time is.
#[tokio::test(start_paused = true)]
async fn the_sweeper_never_takes_the_reservation_of_a_running_session() {
    let limits = vec![Limit {
        window_secs: 86_400,
        ..limit(LimitKind::OutputTokens, 1_000)
    }];
    let proxy = Proxy::new(limits).await;
    let second = Duration::from_secs(1);
    let sweeper = spawn_reservation_ttl_sweeper_with_max_ttl(
        Arc::clone(&proxy.engine),
        second,
        second,
        second,
    );
    let sweep = async || {
        // Longer than the whole relay heartbeat.
        for _ in 0..90 {
            tokio::time::advance(second).await;
            tokio::task::yield_now().await;
        }
    };
    let orphan = proxy.reserve(1).expect("orphan opens");
    let mut session = proxy.open().await;
    // The provider is slow to answer the setup.
    sweep().await;
    assert!(!orphan.is_active());
    let mut usage = session.start_usage();
    let answer = json!({"serverContent": {"modelTurn": {"parts": [{"text": "word".repeat(30)}]}}});
    for _ in 0..2 {
        assert!(proxy.send(&mut usage, text("hello")));
        receive(
            &mut RealtimeStreamMetrics::new(),
            &mut usage,
            answer.clone(),
        );
        sweep().await;
    }
    assert!(usage.take_limit_rejection().is_none());
    assert!(proxy.send(&mut usage, text("hello")));
    drop((usage, session));
    assert_eq!(proxy.output_left(1_000), 940, "the work stays charged");

    // A failed handshake hands its reservation over, so the sweeper guards it.
    let session = proxy.open().await;
    session.finish_handshake(http::StatusCode::BAD_GATEWAY);
    assert_eq!(proxy.output_left(1_000), 939);
    sweep().await;
    assert_eq!(proxy.output_left(1_000), 940);
    sweeper.shutdown().await;
}

/// Google reports as many output as input tokens for each translated second,
/// ahead of the audio that it delivers.
#[tokio::test]
async fn a_live_translation_owes_as_much_audio_as_it_heard() {
    let pcm = |bytes: usize| base64::engine::general_purpose::STANDARD.encode(vec![0_u8; bytes]);
    let second = json!({"realtimeInput": {
        "audio": {"mimeType": "audio/pcm;rate=16000", "data": pcm(32_000)},
    }});
    let delivered = json!({"serverContent": {"modelTurn": {"parts": [{
        "inlineData": {"mimeType": "audio/pcm;rate=24000", "data": pcm(96_000)},
    }]}}});
    let billed = json!({"usageMetadata": {"promptTokenCount": 25, "responseTokenCount": 25}});
    for (modality, owed) in [("AUDIO", 25), ("TEXT", 0)] {
        for (reports, seconds) in [(0, 3), (1, 3), (3, 3)] {
            let proxy = Proxy::with(
                vec![limit(LimitKind::OutputTokens, 1_000)],
                vec![vertex_record(1, "project-a", "global", &[])],
                DialectCache::Inherit,
                true,
            )
            .await;
            let setup = json!({"setup": {
                "model": "models/gemini-4-live-translate",
                "generationConfig": {"responseModalities": [modality]},
            }});
            let mut session = proxy.prepare(DEVELOPER, setup).await.expect("opens");
            let mut usage = session.start_usage();
            let mut metrics = RealtimeStreamMetrics::new();
            for sent in 0..seconds {
                assert!(proxy.send(&mut usage, second.clone()));
                receive(&mut metrics, &mut usage, delivered.clone());
                if sent < reports {
                    receive(&mut metrics, &mut usage, billed.clone());
                }
            }
            receive(&mut metrics, &mut usage, delivered.clone());
            drop((usage, session));
            assert_eq!(
                proxy.output_left(1_000),
                1_000 - 25 * reports - owed * (seconds - reports),
                "{modality}, {reports} reports"
            );
        }
    }
}

/// Measured on Vertex with gemini-4-live-translate: silence brings no speech
/// signal, and one report of 25 input and 25 output tokens per second.
#[tokio::test]
async fn a_live_translation_counts_every_second_as_it_is_sent() {
    // The setup itself reserves 4,000 input tokens.
    const CAP: i64 = 4_000;
    let second = || {
        let pcm = base64::engine::general_purpose::STANDARD.encode([0_u8; 32_000]);
        json!({"realtimeInput": {"audio": {"mimeType": "audio/pcm;rate=16000", "data": pcm}}})
    };
    let billed = json!({"usageMetadata": {"promptTokenCount": 25, "responseTokenCount": 25}});
    for (name, extra) in [
        ("models/gemini-4-live-translate", json!({})),
        (
            "models/gemini-4-live",
            json!({"translationConfig": {"targetLanguageCode": "ko"}}),
        ),
    ] {
        for (reports, seconds) in [(0, 15), (14, 15), (15, 15)] {
            let proxy = Proxy::with(
                vec![limit(LimitKind::InputTokens, CAP)],
                vec![vertex_record(1, "project-a", "global", &[])],
                DialectCache::Inherit,
                true,
            )
            .await;
            let setup = json!({"setup": {"model": name, "generationConfig": extra.clone()}});
            let mut session = proxy.prepare(DEVELOPER, setup).await.expect("opens");
            let mut usage = session.start_usage();
            let mut metrics = RealtimeStreamMetrics::new();
            for sent in 0..seconds {
                assert!(proxy.send(&mut usage, second()));
                if sent < reports {
                    receive(&mut metrics, &mut usage, billed.clone());
                }
            }
            drop((usage, session));
            let left = (0..=CAP)
                .rev()
                .find(|input| proxy.reserve_input(*input).is_some());
            assert_eq!(left, Some(CAP - 25 * seconds), "{name}, {reports} reports");
        }
    }

    let proxy = Proxy::with(
        vec![limit(LimitKind::InputTokens, CAP)],
        vec![vertex_record(1, "project-a", "global", &[])],
        DialectCache::Inherit,
        true,
    )
    .await;
    let setup = json!({"setup": {"model": "models/gemini-4-live-translate"}});
    let mut session = proxy.prepare(DEVELOPER, setup).await.expect("opens");
    let mut usage = session.start_usage();
    let sent = (0..1_000)
        .take_while(|_| proxy.send(&mut usage, second()))
        .count();
    assert_eq!(sent, 160, "160 seconds of 25 tokens fill the limit");
}

// QA 22, 23
#[tokio::test]
async fn an_unused_session_is_refunded_and_a_cancelled_one_keeps_its_work() {
    let limits = vec![
        limit(LimitKind::OutputTokens, 100),
        limit(LimitKind::Requests, 1),
    ];
    let proxy = Proxy::new(limits.clone()).await;
    // The setup was sent, but the relay never started.
    let session = proxy.open().await;
    session.finish(
        RealtimeUsage::default(),
        RealtimeStreamMetrics::new(),
        RealtimeWebSocketTermination::ProxyRelayError,
        RealtimeWebSocketDiagnostics::default(),
    );
    // The relay started, and the client sent nothing.
    let mut session = proxy.open().await;
    let usage = session.start_usage().settle().await;
    session.finish(
        usage,
        RealtimeStreamMetrics::new(),
        RealtimeWebSocketTermination::DownstreamClosed,
        RealtimeWebSocketDiagnostics::default(),
    );
    assert_eq!(proxy.output_left(100), 100, "both requests were refunded");

    // Cancelled while the publisher stops.
    let proxy = Proxy::new(vec![limit(LimitKind::OutputTokens, 100)]).await;
    let mut session = proxy.open().await;
    let mut usage = session.start_usage();
    assert!(proxy.send(&mut usage, text("hello")));
    let answer = json!({"serverContent": {"modelTurn": {"parts": [{"text": "word".repeat(30)}]}}});
    receive(&mut RealtimeStreamMetrics::new(), &mut usage, answer);
    {
        let mut settling = std::pin::pin!(usage.settle());
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(settling.as_mut().poll(&mut context).is_pending());
    }
    assert_eq!(proxy.output_left(100), 70);
    drop(session);
    assert_eq!(proxy.output_left(100), 70, "settled only once");
}

// QA 31
#[tokio::test]
async fn keys_without_a_token_or_cost_limit_are_never_judged() {
    for limits in [
        vec![],
        vec![limit(LimitKind::Requests, 1)],
        vec![Limit {
            kind: LimitKind::Concurrent,
            window_secs: 0,
            cap_micros: 1,
        }],
    ] {
        let proxy = Proxy::new(limits).await;
        let mut session = proxy.open().await;
        let mut usage = session.start_usage();
        for _ in 0..3 {
            assert!(proxy.send(&mut usage, text(&"word".repeat(10_000))));
            receive(
                &mut RealtimeStreamMetrics::new(),
                &mut usage,
                report(1_000_000),
            );
            assert!(usage.take_limit_rejection().is_none());
        }
    }
}

#[tokio::test]
async fn vertex_names_pin_the_configured_project_and_location() {
    let proxy = Proxy::with(
        vec![],
        vec![
            developer_record(),
            vertex_record(2, "project-a", "global", &["us"]),
            vertex_record(3, "project-b", "us", &[]),
        ],
        DialectCache::Inherit,
        true,
    )
    .await;
    let named = |model: &str| json!({"setup": {"model": model}});
    for (project, location, upstream) in [
        ("project-a", "global", 2),
        ("project-a", "us", 2),
        ("project-b", "us", 3),
    ] {
        let model =
            format!("projects/{project}/locations/{location}/publishers/google/models/gemini-live");
        let session = proxy
            .prepare(VERTEX, named(&model))
            .await
            .expect("configured");
        assert_eq!(session.candidate.upstream_id, Uuid::from_u128(upstream));
        assert!(matches!(
            &session.vertex_config().unwrap().target,
            VertexTarget::Regional { project_id, location: at }
                if project_id.as_ref() == project && at.as_ref() == location
        ));
        assert!(!proxy.lifecycle.live_fallback_available(&session));
    }
    for (path, model, status) in [
        (
            VERTEX,
            "projects/project-b/locations/global/publishers/google/models/gemini-live",
            404,
        ),
        (VERTEX, "projects/project-b/models/gemini-live", 400),
        (DEVELOPER, "publishers/google/models/gemini-live", 400),
    ] {
        let error = proxy.prepare(path, named(model)).await.err().expect(model);
        assert_eq!(error.status, status, "{path} {model}");
    }
    // A bare name may use any Vertex upstream, and never the Developer API.
    for model in [
        "gemini-live",
        "models/gemini-live",
        "publishers/google/models/gemini-live",
    ] {
        let session = proxy.prepare(VERTEX, named(model)).await.expect(model);
        assert!(session.vertex_config().is_some());
    }
}

// QA 31
#[tokio::test]
async fn an_openai_session_of_a_limited_key_is_not_judged() {
    let record = UpstreamRecord {
        kind: UpstreamKind::OpenaiApiKey,
        ..developer_record()
    };
    let proxy = Proxy::with(
        vec![limit(LimitKind::InputTokens, 10_000)],
        vec![record],
        DialectCache::Inherit,
        true,
    )
    .await;
    let path = "/v1/realtime";
    let mut session = proxy
        .lifecycle
        .prepare_realtime_websocket(
            &proxy.auth,
            proxy.lifecycle.begin_realtime_websocket(&proxy.auth, path),
            RealtimeWebSocketKind::Openai,
            &proxy.headers,
            RealtimeWebSocketTarget {
                path,
                query: None,
                model: Some("gpt-realtime"),
                codex_backend: false,
            },
            Bytes::new(),
        )
        .await
        .expect("the session opens");
    let mut usage = session.start_usage();
    let done = json!({"type": "response.done", "response": {
        "status": "completed", "usage": {"input_tokens": 1_000_000, "output_tokens": 1},
    }});
    RealtimeStreamMetrics::new().observe_provider_frame_at(
        RealtimeWebSocketKind::Openai,
        &message(&done),
        Instant::now(),
        &mut usage,
    );
    assert!(proxy.send(&mut usage, json!({"type": "response.create"})));
    assert!(usage.take_limit_rejection().is_none());
}

// QA 37
#[tokio::test]
async fn another_replica_rejects_once_it_reads_the_flushed_usage() {
    let limits = || {
        vec![Limit {
            window_secs: 3_600,
            ..limit(LimitKind::OutputTokens, 100)
        }]
    };
    let first = Proxy::new(limits()).await;
    let second = Proxy::new(limits()).await;
    let directory = tempfile::tempdir().unwrap();
    let storage: Arc<dyn cc_lb_storage_api::Storage> = Arc::new(
        crate::common::templated_sqlite_storage(
            &directory.path().join("usage.sqlite"),
            first.clock.clone(),
        )
        .await
        .expect("shared storage"),
    );
    // Without its background task, the second replica reads usage only when it
    // admits a key whose copy is stale.
    let reader = second.engine.start_durable_usage_sync(storage.clone());
    reader
        .await
        .expect("second replica starts")
        .shutdown()
        .await;
    let writer = first.engine.start_durable_usage_sync(storage);
    let writer = writer.await.expect("first replica starts");

    drop(second.open().await);
    let mut session = first.open().await;
    let mut usage = session.start_usage();
    receive(&mut RealtimeStreamMetrics::new(), &mut usage, report(100));
    drop((usage, session));
    drop(second.open().await);
    writer.shutdown().await;
    drop(second.open().await);

    first.clock.advance_secs(301);
    second.clock.advance_secs(301);
    let error = second
        .prepare(DEVELOPER, setup(json!({})))
        .await
        .err()
        .expect("the refreshed window is full");
    assert_eq!((error.status, error.code), (429, "limit_rejected"));
}

/// Only its presence matters: these tests replace the setup themselves.
struct HookedDialect(PassthroughDialect);

impl cc_lb_upstream::UpstreamDialect for HookedDialect {
    fn shape(
        &self,
        context: &cc_lb_upstream::DialectShapeContext,
        upstream: &cc_lb_domain::Upstream,
        principal: &cc_lb_domain::Principal,
        builder: &mut cc_lb_upstream::ShapedRequestBuilder,
    ) -> Result<cc_lb_upstream::ShapedRequest, cc_lb_upstream::DialectError> {
        self.0.shape(context, upstream, principal, builder)
    }

    fn realtime_frame_transform_hook(
        &self,
    ) -> Option<&dyn cc_lb_upstream::RealtimeFrameTransformHook> {
        Some(self)
    }
}

impl cc_lb_upstream::RealtimeFrameTransformHook for HookedDialect {
    fn transform_realtime_frame(
        &self,
        _request: cc_lb_upstream::TransformRealtimeFrameRequest,
    ) -> Result<cc_lb_upstream::TransformRealtimeFrameResult, cc_lb_upstream::ResponseTransformError>
    {
        Ok(cc_lb_upstream::TransformRealtimeFrameResult::Unchanged)
    }
}

// QA 30
#[tokio::test]
async fn a_location_move_admits_the_setup_that_the_plugin_produced() {
    let dialect: Arc<dyn cc_lb_upstream::UpstreamDialect> =
        Arc::new(HookedDialect(PassthroughDialect {
            base_url: "http://upstream.local/".parse().unwrap(),
        }));
    let proxy = Proxy::with(
        vec![limit(LimitKind::OutputTokens, 1_000)],
        vec![vertex_record(1, "project-a", "global", &["us"])],
        DialectCache::PerUpstream(HashMap::from([(Uuid::from_u128(1), dialect)])),
        true,
    )
    .await;
    let original = setup(json!({"maxOutputTokens": 512}));
    let mut session = proxy.prepare(DEVELOPER, original.clone()).await.unwrap();
    proxy
        .lifecycle
        .readmit_live_setup(
            &proxy.auth,
            &mut session,
            &message(&original),
            &message(&setup(json!({"maxOutputTokens": 800}))),
        )
        .expect("800 of 1,000 fit");
    let mut events = proxy.bus.subscribe_lifecycle();
    proxy
        .lifecycle
        .move_live_session(&proxy.auth, &mut session)
        .await
        .expect("us is allowed");
    let reserved = std::iter::from_fn(|| events.try_recv().ok()).find_map(|event| match event {
        LifecycleEvent::LimitDecision {
            decision: LimitDecisionKind::Reserved { amount, .. },
            ..
        } => Some(amount),
        _ => None,
    });
    assert_eq!(reserved, Some(800), "the regional price admits it again");
    assert_eq!(proxy.output_left(1_000), 200);
}

// QA 30
#[tokio::test]
async fn a_setup_from_a_plugin_is_admitted_again() {
    let dialect: Arc<dyn cc_lb_upstream::UpstreamDialect> =
        Arc::new(HookedDialect(PassthroughDialect {
            base_url: "http://upstream.local/".parse().unwrap(),
        }));
    let proxy = Proxy::with(
        vec![limit(LimitKind::OutputTokens, 1_000)],
        vec![developer_record()],
        DialectCache::PerUpstream(HashMap::from([(Uuid::from_u128(1), dialect)])),
        true,
    )
    .await;
    let original = setup(json!({"maxOutputTokens": 512}));
    let readmit = |session: &mut RealtimeWebSocketSession, effective: Value| {
        proxy.lifecycle.readmit_live_setup(
            &proxy.auth,
            session,
            &message(&original),
            &message(&effective),
        )
    };

    let mut session = proxy.prepare(DEVELOPER, original.clone()).await.unwrap();
    assert_eq!(proxy.output_left(1_000), 488);
    readmit(&mut session, setup(json!({"maxOutputTokens": 800}))).expect("800 of 1,000 fit");
    assert_eq!(proxy.output_left(1_000), 200);
    // The relay enforces the new setup.
    let mut usage = session.start_usage();
    assert!(proxy.send(&mut usage, text("hello")));
    assert_eq!(proxy.output_left(1_000), 200);
    drop(usage);

    let mut session = proxy.prepare(DEVELOPER, original.clone()).await.unwrap();
    let error = readmit(&mut session, setup(json!({"maxOutputTokens": 2_000}))).unwrap_err();
    assert_eq!((error.status, error.code), (400, "output_cap_exceeded"));
    drop(session);

    for effective in [
        json!({"setup": {"model": "models/other"}}),
        json!({"setup": {"model": "models/gemini-live", "sessionResumption": {"handle": "h"}}}),
        json!({"setup": {
            "model": "models/gemini-live", "cachedContent": "cachedContents/other",
        }}),
        json!({"notSetup": {}}),
    ] {
        let mut session = proxy.prepare(DEVELOPER, original.clone()).await.unwrap();
        let error = readmit(&mut session, effective.clone()).unwrap_err();
        assert_eq!(
            (error.status, error.code),
            (500, "plugin_setup_conflict"),
            "{effective}"
        );
    }
}
