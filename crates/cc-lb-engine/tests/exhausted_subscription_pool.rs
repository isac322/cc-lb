//! What clients receive when every subscription that could serve a request has
//! used up its quota, for each provider and transport.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_clock::TestClock;
use cc_lb_control::api_keys::principal_view::{DialectCache, PrincipalView, RouterPipelineCache};
use cc_lb_control::{
    DynamicViewBuilder, DynamicViewHolder, RequestEventBus as _, SubscriptionQuotaCacheLike,
};
use cc_lb_domain::{Provider, SubscriptionQuotaCandidateSnapshot, TerminalStrategy};
use cc_lb_engine::builtin_filters::subscription_preference::SubscriptionPreferenceFilter;
use cc_lb_engine::realtime_websocket::{RealtimeWebSocketKind, RealtimeWebSocketTarget};
use cc_lb_engine::responses_websocket::{ResponsesWebSocketGateway, WebSocketError};
use cc_lb_engine::{
    Body, DispatchError, Lifecycle, LifecycleConfig, ProviderScope, UpstreamDispatch,
};
use cc_lb_storage_api::SubscriptionQuotaSample;
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_upstream::SignedRequest;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use parking_lot::Mutex;
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use crate::common::{TestAuthn, TestLifecycleBus, TestState, collect_body, managed_api_key};

const NOW: u64 = 1_800_000_000;
const HOUR: u64 = 3_600;

#[derive(Default)]
struct Quotas(Mutex<HashMap<Uuid, Vec<SubscriptionQuotaCandidateSnapshot>>>);

impl SubscriptionQuotaCacheLike for Quotas {
    fn upsert_observation(&self, _record: &SubscriptionQuotaSample) {}

    fn snapshot_for_upstream(
        &self,
        upstream_id: Uuid,
        _now_unix_millis: u64,
        _max_staleness_secs: u64,
    ) -> Vec<SubscriptionQuotaCandidateSnapshot> {
        self.0.lock().get(&upstream_id).cloned().unwrap_or_default()
    }
}

/// Answers every dispatched request with the provider's own rate limit.
#[derive(Default)]
struct RateLimited(Mutex<Vec<String>>);

#[async_trait]
impl UpstreamDispatch for RateLimited {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let host = request.url().host_str().unwrap_or_default().to_owned();
        self.0.lock().push(host);
        Ok(Response::builder()
            .status(StatusCode::TOO_MANY_REQUESTS)
            .header(http::header::CONTENT_TYPE, "application/json")
            .header(http::header::RETRY_AFTER, "30")
            .body(Body::from(
                r#"{"error":{"message":"from the provider","type":"rate_limit_error"}}"#,
            ))
            .expect("response builds"))
    }
}

struct Fixture {
    lifecycle: Arc<Lifecycle>,
    quotas: Arc<Quotas>,
    upstream: Arc<RateLimited>,
    bus: TestLifecycleBus,
    provider: Provider,
    window: &'static str,
}

fn id(number: usize) -> Uuid {
    Uuid::from_u128(number as u128 + 1)
}

fn fixture(kind: UpstreamKind, provider: Provider, window: &'static str, count: usize) -> Fixture {
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let principal_view = Arc::new(PrincipalView::for_tests(
        "principal-test",
        true,
        vec!["*".to_owned()],
        Vec::new(),
        HashMap::from([(
            "principal-test".to_owned(),
            (
                Some(Arc::new(RouterPipelineCache {
                    user_filters: vec![Arc::new(SubscriptionPreferenceFilter::with_clock(
                        clock.clone(),
                    ))],
                    terminal: TerminalStrategy::FirstPick,
                    instantiation_error: None,
                    provider_filters: None,
                })),
                DialectCache::Inherit,
            ),
        )]),
    ));
    let authn = TestAuthn::with_principal_view(TestState::default(), principal_view.clone());
    let quotas = Arc::new(Quotas::default());
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(authn.clone()))
        .principal_view(principal_view)
        .subscription_quota_cache(quotas.clone())
        .subscription_quota_routing_max_staleness_secs(60)
        .upstream_records(
            (0..count)
                .map(|number| UpstreamRecord {
                    id: id(number),
                    name: format!("sub-{number}"),
                    kind,
                    credential_mode: kind.default_credential_mode(),
                    base_url: Some(Url::parse(&format!("https://sub-{number}.test/")).unwrap()),
                    enabled: true,
                    revision: 1,
                    ..UpstreamRecord::default()
                })
                .collect(),
        )
        .build();
    let upstream = Arc::new(RateLimited::default());
    let bus = TestLifecycleBus::new();
    let lifecycle = Lifecycle::new_with_dynamic_view(
        authn.authn,
        Arc::new(DynamicViewHolder::new(view)),
        upstream.clone(),
        LifecycleConfig::default(),
        clock,
    )
    .with_event_bus(bus.bus_arc());
    Fixture {
        lifecycle: Arc::new(lifecycle),
        quotas,
        upstream,
        bus,
        provider,
        window,
    }
}

impl Fixture {
    fn exhaust(&self, number: usize, resets_at: Option<u64>) {
        self.set_window(
            number,
            json!({"utilization": 1.0, "status": "rejected", "resets_at_unix_secs": resets_at}),
        );
    }

    fn set_window(&self, number: usize, mut window: Value) {
        window["window"] = json!(self.window);
        window["state"] = json!("fresh");
        window["max_staleness_secs"] = json!(60);
        let snapshot = serde_json::from_value(window).expect("snapshot parses");
        self.quotas.0.lock().insert(id(number), vec![snapshot]);
    }

    async fn post(&self, path: &str) -> (StatusCode, HeaderMap, Value) {
        let body = json!({
            "model": "gpt-5-codex", "max_tokens": 1, "input": "hi", "messages": [],
            "contents": [{"role": "user", "parts": [{"text": "hi"}]}],
        });
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .body(Bytes::from(body.to_string()))
            .expect("request builds");
        *request.headers_mut() = client_headers();
        request
            .extensions_mut()
            .insert(ProviderScope(self.provider));
        let auth = self
            .lifecycle
            .authenticate(request.headers())
            .await
            .expect("request authenticates");
        let response = self
            .lifecycle
            .handle(request, &auth)
            .await
            .expect("lifecycle answers");
        let (status, headers, body) = collect_body(response).await;
        let body = serde_json::from_slice(&body).expect("error body is JSON");
        (status, headers, body)
    }

    async fn gateway(&self) -> ResponsesWebSocketGateway {
        let headers = client_headers();
        let auth = self
            .lifecycle
            .authenticate(&headers)
            .await
            .expect("upgrade authenticates");
        ResponsesWebSocketGateway::new(self.lifecycle.clone(), &auth, headers, 1 << 20, 8)
    }

    async fn open_responses_turn(&self) -> WebSocketError {
        let mut gateway = self.gateway().await;
        let auth = gateway.authenticate().await.expect("turn authenticates");
        let frame = json!({
            "type": "response.create", "model": "gpt-5-codex", "store": false,
            "input": [{"role": "user", "content": "hi"}],
        });
        let error = gateway
            .client_message(auth, Bytes::from(frame.to_string()))
            .await
            .expect_err("no subscription can serve the turn");
        gateway.close();
        error
    }

    /// Status and error code of the one request that ended since `events` began.
    fn recorded(
        events: &mut tokio::sync::broadcast::Receiver<cc_lb_lifecycle::LifecycleEvent>,
    ) -> (u16, String) {
        while let Ok(event) = events.try_recv() {
            if let cc_lb_lifecycle::LifecycleEvent::RequestTerminated {
                client_status,
                reason: cc_lb_lifecycle::TerminationReason::ErrorCode(code),
                ..
            } = event
            {
                return (client_status, code);
            }
        }
        panic!("the rejection is recorded");
    }

    fn dispatched(&self) -> Vec<String> {
        self.upstream.0.lock().clone()
    }
}

/// Headers of a client that every subscription kind accepts.
fn client_headers() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert("x-api-key", HeaderValue::from_static(managed_api_key()));
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    headers.insert("user-agent", HeaderValue::from_static("muse-build/1.5.1"));
    headers.insert("x-client-id", HeaderValue::from_static("tbh:test"));
    headers
}

fn frame(error: &WebSocketError) -> Value {
    serde_json::from_slice(&error.to_bytes()).expect("error frame is JSON")
}

fn codex(count: usize) -> Fixture {
    fixture(UpstreamKind::OpenaiOauth, Provider::Openai, "7d", count)
}

#[tokio::test]
async fn openai_http_reports_the_usage_limit_codex_stops_on() {
    let fixture = codex(2);
    fixture.exhaust(0, Some(NOW + 50 * HOUR));
    fixture.exhaust(1, Some(NOW + 2 * HOUR));
    let mut events = fixture.bus.bus.subscribe_lifecycle();

    let (status, headers, body) = fixture.post("/v1/responses").await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers["x-should-retry"], "false");
    assert_eq!(headers["retry-after"], "7200");
    assert_eq!(
        body,
        json!({"error": {
            "type": "usage_limit_reached",
            "code": "usage_limit_reached",
            "message": "all subscription upstreams are quota-exhausted (reset after 2h)",
            "param": null,
            "resets_at": NOW + 2 * HOUR,
            "resets_in_seconds": 7200,
            "retry_after_seconds": 7200,
        }})
    );
    assert!(fixture.dispatched().is_empty());
    assert_eq!(
        Fixture::recorded(&mut events),
        (429, "route_no_upstream_after_filter".to_owned())
    );
}

#[tokio::test]
async fn responses_websocket_reports_the_usage_limit_codex_stops_on() {
    let fixture = codex(2);
    fixture.exhaust(0, Some(NOW + 50 * HOUR));
    fixture.exhaust(1, Some(NOW + 2 * HOUR));

    let mut events = fixture.bus.bus.subscribe_lifecycle();

    let error = fixture.open_responses_turn().await;

    assert_eq!(
        Fixture::recorded(&mut events),
        (429, "route_no_upstream_after_filter".to_owned())
    );
    assert_eq!(
        frame(&error),
        json!({
            "type": "error",
            "status": 429,
            "error": {
                "type": "usage_limit_reached",
                "code": "usage_limit_reached",
                "message": "all subscription upstreams are quota-exhausted (reset after 2h)",
                "param": null,
                "resets_at": NOW + 2 * HOUR,
                "resets_in_seconds": 7200,
            },
            "headers": {"retry-after": "7200"},
        })
    );
}

#[tokio::test]
async fn unknown_reset_is_left_out_on_both_openai_transports() {
    let fixture = codex(2);
    fixture.exhaust(0, None);
    // This reset passed, so the account may serve again at its next reading.
    fixture.exhaust(1, Some(NOW - 1));

    let (status, headers, body) = fixture.post("/v1/responses").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(!headers.contains_key("retry-after"));
    let http_error = json!({
        "type": "usage_limit_reached",
        "code": "usage_limit_reached",
        "message": "all subscription upstreams are quota-exhausted",
        "param": null,
    });
    assert_eq!(body["error"], http_error);

    let frame = frame(&fixture.open_responses_turn().await);
    assert_eq!(frame["error"], http_error);
    assert!(frame.get("headers").is_none());
}

#[tokio::test]
async fn cooling_peer_keeps_the_pool_from_counting_as_exhausted() {
    let fixture = codex(3);
    fixture.exhaust(0, Some(NOW + 2 * HOUR));
    fixture.exhaust(1, Some(NOW + 2 * HOUR));
    // The only account with quota left is rate-limited for a moment.
    fixture
        .gateway()
        .await
        .record_session_rate_limited_with_retry_after(id(2), Some(30));

    let error = fixture.open_responses_turn().await;
    assert_eq!(error.status, 503);
    assert_eq!(error.code, "route_no_upstream_after_filter");
    assert_eq!(frame(&error)["error"]["type"], "server_error");

    // HTTP tries it, and its own answer reaches the client.
    let (status, _, body) = fixture.post("/v1/responses").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["error"]["message"], "from the provider");
    assert_eq!(fixture.dispatched(), ["sub-2.test"]);
}

#[tokio::test]
async fn cooling_exhausted_accounts_count_toward_the_earliest_reset() {
    let fixture = fixture(UpstreamKind::XaiOauth, Provider::Xai, "xai_weekly", 2);
    fixture.exhaust(0, Some(NOW + HOUR));
    fixture.exhaust(1, Some(NOW + 2 * HOUR));

    // With none, one, and both of them set aside for a cooldown.
    for cooling in [None, Some(1), Some(0)] {
        if let Some(number) = cooling {
            fixture
                .gateway()
                .await
                .record_session_rate_limited_with_retry_after(id(number), Some(30));
        }
        let (status, headers, body) = fixture.post("/v1/responses").await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{cooling:?}: {body}");
        assert_eq!(headers["retry-after"], "3600", "{cooling:?}");
        assert_eq!(body["error"]["type"], "rate_limit_error");
    }
    assert!(fixture.dispatched().is_empty());
}

#[tokio::test]
async fn gemini_reports_the_quota_details_gemini_cli_stops_on() {
    let fixture = fixture(UpstreamKind::GeminiOauth, Provider::Gemini, "gemini_7d", 2);
    fixture.exhaust(0, Some(NOW + 2 * HOUR));
    fixture.exhaust(1, None);

    let (status, headers, body) = fixture
        .post("/v1beta/models/gemini-2.5-pro:generateContent")
        .await;

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers["retry-after"], "7200");
    assert_eq!(body["error"]["status"], "RESOURCE_EXHAUSTED");
    assert_eq!(
        body["error"]["details"],
        json!([
            {
                "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                "reason": "QUOTA_EXHAUSTED",
                "domain": "cloudcode-pa.googleapis.com",
            },
            {"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "7200s"},
        ])
    );
}

#[tokio::test]
async fn muse_reports_an_exhausted_pool_even_with_one_subscription() {
    let fixture = fixture(UpstreamKind::MuseOauth, Provider::Muse, "muse_5h", 1);
    fixture.exhaust(0, Some(NOW + 2 * HOUR));

    for path in ["/v1/responses", "/v1/messages"] {
        let (status, headers, body) = fixture.post(path).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{path}: {body}");
        assert_eq!(headers["retry-after"], "7200");
        assert_eq!(body["error"]["type"], "rate_limit_error");
        assert_eq!(body.get("type").is_some(), path == "/v1/messages");
    }

    let headers = client_headers();
    let auth = fixture
        .lifecycle
        .authenticate(&headers)
        .await
        .expect("voice session authenticates");
    let path = "/v1/realtime";
    let error = fixture
        .lifecycle
        .prepare_realtime_websocket(
            &auth,
            fixture.lifecycle.begin_realtime_websocket(&auth, path),
            RealtimeWebSocketKind::MuseVoice,
            &headers,
            RealtimeWebSocketTarget {
                path,
                query: None,
                model: Some("muse-voice"),
                codex_backend: false,
            },
            Bytes::new(),
        )
        .await
        .err()
        .expect("no subscription can serve the voice session");
    assert_eq!(error.status, 429);
    assert_eq!(frame(&error)["headers"]["retry-after"], "7200");
    assert!(fixture.dispatched().is_empty());
}

#[tokio::test]
async fn inactive_subscription_is_not_an_exhausted_quota() {
    let fixture = fixture(UpstreamKind::MuseOauth, Provider::Muse, "muse_5h", 1);
    fixture.set_window(0, json!({"disabled_reason": "subscription_inactive"}));

    let (status, headers, body) = fixture.post("/v1/responses").await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!headers.contains_key("retry-after"));
    assert_eq!(body["error"]["type"], "route_no_upstream_after_filter");
}
