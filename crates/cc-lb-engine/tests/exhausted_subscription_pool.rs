//! What clients receive when every subscription that could serve a request has
//! used up its quota, for each provider and transport.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_clock::TestClock;
use cc_lb_control::api_keys::principal_view::{
    DialectCache, PrincipalView, RouterPipelineCache, ShapePluginCache,
};
use cc_lb_control::{
    DynamicViewBuilder, DynamicViewHolder, RequestEventBus as _, SubscriptionQuotaCacheLike,
};
use cc_lb_domain::{
    Principal, Provider, SubscriptionQuotaCandidateSnapshot, TerminalStrategy, UpstreamCandidate,
};
use cc_lb_engine::builtin_filters::subscription_preference::SubscriptionPreferenceFilter;
use cc_lb_engine::realtime_websocket::{RealtimeWebSocketKind, RealtimeWebSocketTarget};
use cc_lb_engine::responses_websocket::{ResponsesWebSocketGateway, WebSocketError};
use cc_lb_engine::{
    Body, DispatchError, Lifecycle, LifecycleConfig, ProviderScope, UpstreamDispatch,
};
use cc_lb_routing::{FilterError, FilterOutput, FilterPlugin, RoutingContext};
use cc_lb_storage_api::SubscriptionQuotaSample;
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_upstream::SignedRequest;
use http::{HeaderMap, HeaderValue, Method, Request, Response, StatusCode};
use parking_lot::Mutex;
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use crate::common::{
    PassthroughDialect, TestAuthn, TestLifecycleBus, TestState, collect_body, managed_api_key,
};
use crate::upstream_affinity::{MemoryAffinityStore, affinity_key, grok_key, opaque_request};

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

/// A router plugin that refuses some upstreams and can trap on one.
#[derive(Default)]
struct TestPlugin {
    refuses: Mutex<Vec<Uuid>>,
    traps_on: Mutex<Option<Uuid>>,
}

impl FilterPlugin for TestPlugin {
    fn filter(
        &self,
        _ctx: &RoutingContext,
        _principal: &Principal,
        candidates: &[UpstreamCandidate],
    ) -> Result<FilterOutput, FilterError> {
        let trap = *self.traps_on.lock();
        if candidates.iter().any(|c| Some(c.upstream_id) == trap) {
            return Err(FilterError::Trap {
                reason: "trapped".to_owned(),
            });
        }
        let refused = self.refuses.lock();
        Ok(FilterOutput {
            kept_upstream_ids: candidates
                .iter()
                .map(|candidate| candidate.upstream_id)
                .filter(|id| !refused.contains(id))
                .collect(),
            reason: "refuse".to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        })
    }

    fn plugin_id(&self) -> Uuid {
        Uuid::nil()
    }

    fn plugin_name(&self) -> &str {
        "refuse"
    }
}

struct Fixture {
    lifecycle: Arc<Lifecycle>,
    quotas: Arc<Quotas>,
    plugin: Arc<TestPlugin>,
    upstream: Arc<RateLimited>,
    owners: Arc<MemoryAffinityStore>,
    bus: TestLifecycleBus,
    provider: Provider,
    window: &'static str,
}

fn id(number: usize) -> Uuid {
    Uuid::from_u128(number as u128 + 1)
}

fn fixture(kind: UpstreamKind, provider: Provider, window: &'static str, count: usize) -> Fixture {
    fixture_with(kind, provider, window, count, true, DialectCache::Inherit)
}

fn fixture_with(
    kind: UpstreamKind,
    provider: Provider,
    window: &'static str,
    count: usize,
    subscription_filter: bool,
    dialect: DialectCache,
) -> Fixture {
    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let plugin = Arc::new(TestPlugin::default());
    let mut user_filters: Vec<Arc<dyn FilterPlugin>> = vec![plugin.clone()];
    if subscription_filter {
        user_filters.push(Arc::new(SubscriptionPreferenceFilter::with_clock(
            clock.clone(),
        )));
    }
    // xAI keeps account resources behind its API host only.
    let domain = if kind == UpstreamKind::XaiOauth {
        "api.x.ai"
    } else {
        "test"
    };
    let principal_view = Arc::new(PrincipalView::for_tests(
        "principal-test",
        true,
        vec!["*".to_owned()],
        Vec::new(),
        HashMap::from([(
            "principal-test".to_owned(),
            (
                Some(Arc::new(RouterPipelineCache {
                    user_filters,
                    terminal: TerminalStrategy::FirstPick,
                    instantiation_error: None,
                    provider_filters: None,
                })),
                dialect,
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
                    base_url: Some(Url::parse(&format!("https://sub-{number}.{domain}/")).unwrap()),
                    enabled: true,
                    revision: 1,
                    ..UpstreamRecord::default()
                })
                .collect(),
        )
        .build();
    let upstream = Arc::new(RateLimited::default());
    let owners = Arc::new(MemoryAffinityStore::default());
    let bus = TestLifecycleBus::new();
    let lifecycle = Lifecycle::new_with_dynamic_view(
        authn.authn,
        Arc::new(DynamicViewHolder::new(view)),
        upstream.clone(),
        LifecycleConfig::default(),
        clock,
    )
    .with_upstream_affinity_store(owners.clone())
    .with_event_bus(bus.bus_arc());
    Fixture {
        lifecycle: Arc::new(lifecycle),
        quotas,
        plugin,
        upstream,
        owners,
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
        self.post_body(path, body).await
    }

    async fn post_body(&self, path: &str, body: Value) -> (StatusCode, HeaderMap, Value) {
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

    /// Rate-limits an account for 30 seconds in every session.
    async fn cool_down(&self, number: usize) {
        self.gateway()
            .await
            .record_session_rate_limited_with_retry_after(id(number), Some(30));
    }

    async fn open_realtime(&self, kind: RealtimeWebSocketKind) -> WebSocketError {
        let headers = client_headers();
        let auth = self
            .lifecycle
            .authenticate(&headers)
            .await
            .expect("session authenticates");
        let path = "/v1/realtime";
        self.lifecycle
            .prepare_realtime_websocket(
                &auth,
                self.lifecycle.begin_realtime_websocket(&auth, path),
                kind,
                &headers,
                RealtimeWebSocketTarget {
                    path,
                    query: None,
                    model: Some("voice"),
                    codex_backend: false,
                },
                Bytes::new(),
            )
            .await
            .err()
            .expect("no subscription can serve the session")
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
        self.open_turn(responses_turn()).await
    }

    async fn open_turn(&self, frame: Value) -> WebSocketError {
        let mut gateway = self.gateway().await;
        let error = Self::refused_turn(&mut gateway, frame).await;
        gateway.close();
        error
    }

    /// The account that the first turn of a new session is sent to.
    async fn dispatched_turn(&self) -> Uuid {
        let mut gateway = self.gateway().await;
        let auth = gateway.authenticate().await.expect("turn authenticates");
        let turn = gateway
            .client_message(auth, Bytes::from(responses_turn().to_string()))
            .await
            .expect("an account can serve the turn")
            .expect("turn dispatches");
        gateway.close();
        turn.candidates[0].upstream_id
    }

    async fn refused_turn(gateway: &mut ResponsesWebSocketGateway, frame: Value) -> WebSocketError {
        let auth = gateway.authenticate().await.expect("turn authenticates");
        gateway
            .client_message(auth, Bytes::from(frame.to_string()))
            .await
            .expect_err("no subscription can serve the turn")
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

fn responses_turn() -> Value {
    json!({
        "type": "response.create", "model": "gpt-5-codex", "store": false,
        "input": [{"role": "user", "content": "hi"}],
    })
}

/// Subscriptions that the router keeps when only one is left, with a route each.
const KEPT_ALONE: [(UpstreamKind, Provider, &str, &str); 3] = [
    (
        UpstreamKind::OpenaiOauth,
        Provider::Openai,
        "7d",
        "/v1/responses",
    ),
    (
        UpstreamKind::AnthropicOauth,
        Provider::Anthropic,
        "7d",
        "/v1/messages",
    ),
    (
        UpstreamKind::GeminiOauth,
        Provider::Gemini,
        "gemini_7d",
        "/v1beta/models/gemini-2.5-pro:generateContent",
    ),
];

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
    fixture.exhaust(1, None);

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
async fn account_serves_from_its_reset_without_a_new_reading() {
    for (kind, provider, window, path) in KEPT_ALONE {
        let fixture = fixture(kind, provider, window, 2);
        fixture.exhaust(0, Some(NOW + HOUR));
        fixture.exhaust(1, Some(NOW));

        if provider == Provider::Openai {
            assert_eq!(fixture.dispatched_turn().await, id(1), "{kind:?}");
        }
        let (_, _, body) = fixture.post(path).await;
        assert_eq!(body["error"]["message"], "from the provider", "{kind:?}");
        assert_eq!(fixture.dispatched(), ["sub-1.test"], "{kind:?}");
    }
}

#[tokio::test]
async fn cooling_peer_keeps_the_pool_from_counting_as_exhausted() {
    let fixture = codex(3);
    fixture.exhaust(0, Some(NOW + 2 * HOUR));
    fixture.exhaust(1, Some(NOW + 2 * HOUR));
    // The only account with quota left is rate-limited for a moment.
    fixture.cool_down(2).await;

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
            fixture.cool_down(number).await;
        }
        let (status, headers, body) = fixture.post("/v1/responses").await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{cooling:?}: {body}");
        assert_eq!(headers["retry-after"], "3600", "{cooling:?}");
        assert_eq!(body["error"]["type"], "rate_limit_error");
    }
    assert!(fixture.dispatched().is_empty());
}

#[tokio::test]
async fn exhausted_pool_is_not_sent_upstream_while_accounts_cool_down() {
    for (kind, provider, window, path) in KEPT_ALONE {
        for cooling in 0..=3 {
            let fixture = fixture(kind, provider, window, 3);
            for number in 0..3 {
                fixture.exhaust(number, Some(NOW + (number as u64 + 1) * HOUR));
            }
            for number in 0..cooling {
                fixture.cool_down(number).await;
            }

            let (status, headers, body) = fixture.post(path).await;

            let case = format!("{kind:?}, {cooling} of 3 cooling: {body}");
            assert!(fixture.dispatched().is_empty(), "{case}");
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{case}");
            assert_eq!(headers["retry-after"], "3600", "{case}");
            if provider == Provider::Openai {
                let frame = frame(&fixture.open_responses_turn().await);
                assert_eq!(frame["status"], 429, "{case}");
                assert_eq!(frame["error"]["resets_in_seconds"], 3600, "{case}");
            }
        }
    }
}

#[tokio::test]
async fn only_exhausted_account_is_still_sent_upstream() {
    for (kind, provider, window, path) in KEPT_ALONE {
        for cooling in [false, true] {
            let fixture = fixture(kind, provider, window, 1);
            fixture.exhaust(0, Some(NOW + HOUR));
            if cooling {
                fixture.cool_down(0).await;
            }
            assert_eq!(
                fixture.post(path).await.2["error"]["message"],
                "from the provider"
            );
            assert_eq!(fixture.dispatched(), ["sub-0.test"], "{kind:?}, {cooling}");
            if provider == Provider::Openai {
                assert_eq!(fixture.dispatched_turn().await, id(0), "{cooling}");
            }
        }
    }
}

#[tokio::test]
async fn open_websocket_session_reports_an_exhausted_pool() {
    let fixture = codex(2);
    let mut gateway = fixture.gateway().await;
    let auth = gateway.authenticate().await.expect("turn authenticates");
    let turn = gateway
        .client_message(auth, Bytes::from(responses_turn().to_string()))
        .await
        .expect("accounts have quota")
        .expect("turn dispatches");
    let owner = turn.candidates[0].clone();
    gateway.assign_connection(turn.turn_id, 1, owner.upstream_id, &owner.upstream_name);
    gateway
        .validate_send(turn.turn_id)
        .await
        .expect("account is eligible");
    assert!(gateway.sent(turn.turn_id).is_empty());
    for kind in ["response.created", "response.completed"] {
        let event = json!({"type": kind, "response": {
            "id": "resp_1", "object": "response", "model": "gpt-5-codex",
            "status": if kind == "response.created" { "in_progress" } else { "completed" },
            "store": false, "output": [], "usage": null,
        }});
        gateway
            .provider_message(1, &Bytes::from(event.to_string()))
            .await
            .expect("provider event is accepted");
    }
    assert_eq!(gateway.session_upstream(), Some(owner.upstream_id));

    // The account of the open connection resets last.
    let owner = usize::from(owner.upstream_id == id(1));
    fixture.exhaust(owner, Some(NOW + 50 * HOUR));
    fixture.exhaust(1 - owner, Some(NOW + HOUR));

    let error = Fixture::refused_turn(&mut gateway, responses_turn()).await;
    assert_eq!(error.status, 429);
    assert_eq!(frame(&error)["error"]["resets_in_seconds"], 3600);

    // Only the account that owns the response can continue it.
    let mut continued = responses_turn();
    continued["previous_response_id"] = json!("resp_1");
    let auth = gateway.authenticate().await.expect("turn authenticates");
    let turn = gateway
        .client_message(auth, Bytes::from(continued.to_string()))
        .await
        .expect("the owner is asked")
        .expect("turn dispatches");
    assert_eq!(turn.candidates[0].upstream_id, id(owner));
    gateway.close();
}

#[tokio::test]
async fn owned_request_does_not_get_the_answer_for_the_pool() {
    let fixture = fixture(UpstreamKind::AnthropicOauth, Provider::Anthropic, "7d", 2);
    fixture.exhaust(0, Some(NOW + HOUR));
    fixture.exhaust(1, Some(NOW + HOUR));
    fixture.owners.insert(affinity_key("owned"), id(1));

    let body = serde_json::from_slice(&opaque_request(&["owned"], false)).expect("body is JSON");
    fixture.post_body("/v1/messages", body).await;

    assert_eq!(fixture.dispatched(), ["sub-1.test"]);

    // xAI holds back an exhausted owner, and no other account can take over.
    let fixture = self::fixture(UpstreamKind::XaiOauth, Provider::Xai, "xai_weekly", 2);
    fixture.exhaust(0, Some(NOW + HOUR));
    fixture.exhaust(1, Some(NOW + HOUR));
    fixture.owners.insert(grok_key("resp_1"), id(1));
    let body = json!({"model": "grok-4", "previous_response_id": "resp_1", "input": "hi"});

    assert_eq!(fixture.post_body("/v1/responses", body).await.0, 409);
    assert!(fixture.dispatched().is_empty());
}

#[tokio::test]
async fn only_account_that_can_hold_xai_resources_reports_its_reset() {
    let fixture = fixture(UpstreamKind::XaiOauth, Provider::Xai, "xai_weekly", 1);
    fixture.exhaust(0, Some(NOW + HOUR));
    let mut body = json!({
        "model": "grok-4", "store": false, "input": "hi",
        "tools": [{"type": "collections_search", "collection_ids": ["col_1"]}],
    });

    let (status, headers, _) = fixture.post_body("/v1/responses", body.clone()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers["retry-after"], "3600");
    assert!(fixture.dispatched().is_empty());

    body["type"] = json!("response.create");
    let mut gateway = fixture.gateway().await.with_provider(Some(Provider::Xai));
    let error = Fixture::refused_turn(&mut gateway, body.clone()).await;
    assert_eq!(error.status, 429);
    assert_eq!(frame(&error)["headers"]["retry-after"], "3600");

    // The refused turn leaves the session usable once the account has quota.
    fixture.quotas.0.lock().clear();
    let auth = gateway.authenticate().await.expect("turn authenticates");
    let turn = gateway
        .client_message(auth, Bytes::from(body.to_string()))
        .await
        .expect("the account has quota")
        .expect("turn dispatches");
    assert_eq!(turn.candidates[0].upstream_id, id(0));
    gateway.close();
}

#[tokio::test]
async fn plugin_that_can_reshape_a_websocket_turn_keeps_the_usage_limit() {
    let dialect = DialectCache::Explicit(ShapePluginCache {
        dialect: Arc::new(PassthroughDialect {
            base_url: Url::parse("https://sub-0.test/").unwrap(),
        }),
    });
    let fixture = fixture_with(
        UpstreamKind::OpenaiOauth,
        Provider::Openai,
        "7d",
        2,
        true,
        dialect,
    );
    fixture.exhaust(0, Some(NOW + HOUR));
    fixture.exhaust(1, Some(NOW + HOUR));
    let mut turn = responses_turn();
    turn["service_tier"] = json!("scale");

    assert_eq!(fixture.open_turn(turn).await.status, 429);
}

#[tokio::test]
async fn plugin_refusal_is_not_an_exhausted_quota() {
    for (kind, provider, window) in [
        (UpstreamKind::XaiOauth, Provider::Xai, "xai_weekly"),
        (UpstreamKind::OpenaiOauth, Provider::Openai, "7d"),
    ] {
        // Three exhausted accounts, and one with quota that the plugin refuses.
        let fixture = fixture(kind, provider, window, 4);
        for number in 0..3 {
            fixture.exhaust(number, Some(NOW + HOUR));
        }
        fixture.plugin.refuses.lock().push(id(3));
        assert_eq!(fixture.post("/v1/responses").await.0, 503, "{kind:?}");
        if provider == Provider::Openai {
            assert_eq!(fixture.open_responses_turn().await.status, 503);
        }

        // The plugin would still refuse every account after its reset.
        fixture.plugin.refuses.lock().extend((0..3).map(id));
        assert_eq!(fixture.post("/v1/responses").await.0, 503, "{kind:?}");
        if provider == Provider::Openai {
            assert_eq!(fixture.open_responses_turn().await.status, 503);
        }
        assert!(fixture.dispatched().is_empty());
    }
}

#[tokio::test]
async fn exhausted_pool_answers_for_plugins_that_would_refuse_or_trap() {
    let fixture = codex(2);
    fixture.exhaust(0, Some(NOW + HOUR));
    fixture.exhaust(1, Some(NOW + HOUR));
    fixture.plugin.refuses.lock().push(id(0));
    *fixture.plugin.traps_on.lock() = Some(id(1));

    assert_eq!(fixture.post("/v1/responses").await.0, 429);
    assert_eq!(fixture.open_responses_turn().await.status, 429);
    assert!(fixture.dispatched().is_empty());
}

#[tokio::test]
async fn plugin_trap_on_an_account_with_quota_is_not_an_exhausted_quota() {
    // Cooling accounts run through the filters one by one, in this order.
    for (cooling, trapped) in [(false, 0), (true, 0), (true, 2)] {
        let fixture = fixture(UpstreamKind::XaiOauth, Provider::Xai, "xai_weekly", 3);
        for number in (0..3).filter(|number| *number != trapped) {
            fixture.exhaust(number, Some(NOW + HOUR));
        }
        *fixture.plugin.traps_on.lock() = Some(id(trapped));
        if cooling {
            for number in 0..3 {
                fixture.cool_down(number).await;
            }
        }
        let (status, headers, _) = fixture.post("/v1/responses").await;
        assert!(status.is_server_error(), "{cooling}, {trapped}: {status}");
        assert!(!headers.contains_key("x-should-retry"));
        assert!(fixture.dispatched().is_empty());
    }
}

#[tokio::test]
async fn router_without_the_subscription_filter_does_not_judge_quota() {
    let custom_only = || {
        fixture_with(
            UpstreamKind::OpenaiOauth,
            Provider::Openai,
            "7d",
            2,
            false,
            DialectCache::Inherit,
        )
    };
    let fixture = custom_only();
    fixture.exhaust(0, Some(NOW + HOUR));
    fixture.exhaust(1, Some(NOW + HOUR));
    fixture.post("/v1/responses").await;
    assert!(!fixture.dispatched().is_empty());

    // A cooling account does not replace the healthy one that the plugin refuses.
    let fixture = custom_only();
    fixture.exhaust(0, Some(NOW + HOUR));
    fixture.cool_down(0).await;
    fixture.plugin.refuses.lock().push(id(1));
    assert_eq!(fixture.open_responses_turn().await.status, 503);
}

#[tokio::test]
async fn openai_realtime_reports_the_usage_limit() {
    let fixture = codex(2);
    fixture.exhaust(0, Some(NOW + 50 * HOUR));
    fixture.exhaust(1, Some(NOW + 2 * HOUR));

    let error = fixture.open_realtime(RealtimeWebSocketKind::Openai).await;

    let frame = frame(&error);
    assert_eq!(frame["status"], 429);
    assert_eq!(frame["error"]["type"], "usage_limit_reached");
    assert_eq!(frame["error"]["resets_at"], NOW + 2 * HOUR);
    assert_eq!(frame["headers"], json!({"retry-after": "7200"}));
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

    let error = fixture
        .open_realtime(RealtimeWebSocketKind::MuseVoice)
        .await;
    assert_eq!(error.status, 429);
    assert_eq!(frame(&error)["headers"]["retry-after"], "7200");
    assert!(fixture.dispatched().is_empty());
}

#[tokio::test]
async fn muse_account_that_cannot_take_the_input_is_not_an_exhausted_quota() {
    let image = json!({"model": "muse-spark-1.3", "input": [{
        "role": "user",
        "content": [{"type": "input_image", "image_url": "data:image/png;base64,AA=="}],
    }]});
    let accepts = |fixture: &Fixture, number: usize, input: &[&str]| {
        let holder = fixture.lifecycle.dynamic_view();
        let view = holder.load();
        let record = view.upstream_by_id(id(number)).expect("upstream exists");
        let catalog = json!({"data": [{
            "id": "muse-spark-1.3",
            "metadata": {"muse-code": {"modalities": {"input": input, "output": ["text"]}}},
        }]});
        view.model_support.observe_catalog(record, &catalog, NOW);
    };

    // Alone, it is refused the same way with and without quota.
    let fixture = fixture(UpstreamKind::MuseOauth, Provider::Muse, "muse_5h", 2);
    accepts(&fixture, 0, &["text"]);
    accepts(&fixture, 1, &["text"]);
    let with_quota = fixture.post_body("/v1/responses", image.clone()).await;
    assert_eq!(with_quota.0, StatusCode::SERVICE_UNAVAILABLE);
    fixture.exhaust(0, Some(NOW + HOUR));
    fixture.exhaust(1, Some(NOW + 5 * HOUR));
    let exhausted = fixture.post_body("/v1/responses", image.clone()).await;
    assert_eq!(exhausted.0, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(exhausted.2, with_quota.2);

    // Next to an account that takes images, only the reset of that one counts.
    accepts(&fixture, 1, &["text", "image"]);
    let (status, headers, _) = fixture.post_body("/v1/responses", image).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers["retry-after"], "18000");
    assert!(fixture.dispatched().is_empty());
}

#[tokio::test]
async fn request_no_chatgpt_subscription_accepts_is_not_an_exhausted_quota() {
    let http = json!({"model": "gpt-5-codex", "input": "hi", "prompt": {"id": "pmpt_1"}});
    let ws = json!({
        "type": "response.create", "model": "gpt-5-codex", "input": "hi", "store": false,
        "service_tier": "scale",
    });

    let fixture = codex(2);
    let (status, _, body) = fixture.post_body("/v1/responses", http.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "with quota: {body}");

    fixture.exhaust(0, Some(NOW + HOUR));
    fixture.exhaust(1, Some(NOW + HOUR));
    let (status, _, body) = fixture.post_body("/v1/responses", http).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(fixture.open_turn(ws).await.status, 503);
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
