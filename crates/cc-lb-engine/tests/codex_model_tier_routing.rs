use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_clock::TestClock;
use cc_lb_control::api_keys::principal_view::{DialectCache, PrincipalView, RouterPipelineCache};
use cc_lb_control::{
    CodexModelCatalogCache, DynamicViewBuilder, DynamicViewHolder, RequestEventBus,
    UpstreamStatusSnapshot, parse_codex_models_snapshot,
};
use cc_lb_domain::{TerminalStrategy, Upstream};
use cc_lb_engine::{
    ApiKeyAwareSignerFactory, Body, DispatchError, Lifecycle, LifecycleConfig, UpstreamDispatch,
};
use cc_lb_lifecycle::LifecycleEvent;
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_upstream::{
    RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError, SignerFactory,
    SigningCapability, UpstreamError,
};
use http::header::CONTENT_TYPE;
use http::{Request, Response, StatusCode};
use parking_lot::RwLock;
use serde_json::{Value, json};
use url::Url;
use uuid::Uuid;

use crate::common::{TestLifecycleBus, collect_body, managed_api_key, managed_authn};

const PRINCIPAL: &str = "principal-codex-tier";
const NOW: u64 = 1_750_000_000;

struct DummySignerFactory;
impl ApiKeyAwareSignerFactory for DummySignerFactory {
    fn with_router_choice(&self, _: String) -> Arc<dyn SignerFactory> {
        Arc::new(DummySignerFactory)
    }
}
#[async_trait]
impl SignerFactory for DummySignerFactory {
    async fn build(&self, _: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        Ok(Arc::new(DummySigner))
    }
}
struct DummySigner;
#[async_trait]
impl Signer for DummySigner {
    async fn sign(
        &self,
        shaped: ShapedRequest,
        cap: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        Ok(SignedRequest::from_shaped(shaped, cap))
    }
    async fn on_unauthorized(&self, _: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }
}

#[derive(Clone)]
enum MockReply {
    Json(StatusCode, Value),
    RateLimit,
}

struct MockDispatcher {
    replies: Mutex<HashMap<Uuid, Vec<MockReply>>>,
    seen: Mutex<Vec<(Uuid, String)>>,
}

impl MockDispatcher {
    fn new(replies: HashMap<Uuid, Vec<MockReply>>) -> Self {
        Self {
            replies: Mutex::new(replies),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn seen_upstreams(&self) -> Vec<Uuid> {
        self.seen
            .lock()
            .expect("lock")
            .iter()
            .map(|(id, _)| *id)
            .collect()
    }
}

#[async_trait]
impl UpstreamDispatch for MockDispatcher {
    async fn dispatch(&self, req: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let upstream_id = req.upstream_id().expect("upstream id");
        let path = req.url().path().to_owned();
        self.seen.lock().expect("lock").push((upstream_id, path));

        let reply = self
            .replies
            .lock()
            .expect("lock")
            .get_mut(&upstream_id)
            .and_then(|q| {
                if q.is_empty() {
                    None
                } else {
                    Some(q.remove(0))
                }
            })
            .unwrap_or_else(|| {
                MockReply::Json(
                    StatusCode::OK,
                    json!({
                        "id": format!("resp_{}", upstream_id.simple()),
                        "object": "response",
                        "status": "completed",
                        "service_tier": "default",
                        "usage": {"input_tokens": 100, "output_tokens": 50, "total_tokens": 150}
                    }),
                )
            });

        match reply {
            MockReply::Json(status, body) => Ok(Response::builder()
                .status(status)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(&body).expect("json")))
                .expect("response")),
            MockReply::RateLimit => Ok(Response::builder()
                .status(StatusCode::TOO_MANY_REQUESTS)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    br#"{"error":{"message":"rate limited","type":"rate_limit_error"}}"#.to_vec(),
                ))
                .expect("response")),
        }
    }
}

fn oauth_upstream(id: Uuid, name: &str) -> UpstreamRecord {
    UpstreamRecord {
        id,
        name: name.to_owned(),
        kind: UpstreamKind::OpenaiOauth,
        base_url: Some(Url::parse("https://chatgpt.com/backend-api/codex").expect("url")),
        enabled: true,
        ..UpstreamRecord::default()
    }
}

fn api_upstream(id: Uuid) -> UpstreamRecord {
    UpstreamRecord {
        id,
        name: format!("platform-{id}"),
        enabled: true,
        kind: UpstreamKind::OpenaiApiKey,
        ..Default::default()
    }
}

fn public_post(path: &str, body: Value) -> Request<Bytes> {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header("x-api-key", managed_api_key())
        .header(CONTENT_TYPE, "application/json")
        .body(Bytes::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    request
        .extensions_mut()
        .insert(cc_lb_engine::ProviderScope(cc_lb_domain::Provider::Openai));
    request
}

#[tokio::test]
async fn image_retry_never_reintroduces_incompatible_subscription() {
    let oauth = Uuid::from_u128(1);
    let api = Uuid::from_u128(2);
    let wif = Uuid::from_u128(3);
    let mut federated = api_upstream(wif);
    federated.credential_mode = cc_lb_storage_api::CredentialMode::Wif;
    let dispatcher = Arc::new(MockDispatcher::new(HashMap::from([
        (api, vec![MockReply::RateLimit]),
        (
            wif,
            vec![MockReply::Json(
                StatusCode::OK,
                json!({"data":[{"b64_json":"YQ=="}]}),
            )],
        ),
    ])));
    let lifecycle = build_lifecycle(
        vec![
            federated,
            api_upstream(api),
            oauth_upstream(oauth, "subscription"),
        ],
        Default::default(),
        vec![],
        dispatcher.clone(),
        None,
    )
    .await;
    let request = public_post(
        "/v1/images/generations",
        json!({"model":"gpt-image-2.6-flare","prompt":"red"}),
    );
    let (status, _, _) = send(&lifecycle, request).await;
    assert_eq!(dispatcher.seen_upstreams(), [api, wif]);
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn explicit_image_selection_without_platform_never_dispatches() {
    let dispatcher = Arc::new(MockDispatcher::new(HashMap::new()));
    let lifecycle = build_lifecycle(
        vec![oauth_upstream(Uuid::new_v4(), "subscription")],
        Default::default(),
        vec![],
        dispatcher.clone(),
        None,
    )
    .await;
    for path in ["/v1/images/generations", "/v1/images/edits"] {
        let (status, _, _) = send(
            &lifecycle,
            public_post(path, json!({"model":"gpt-image-2.5-flare","prompt":"red"})),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    }
    assert!(dispatcher.seen_upstreams().is_empty());
}

#[tokio::test]
async fn model_evidence_changes_selection_without_losing_cold_fallback() {
    let a = Uuid::from_u128(1);
    let b = Uuid::from_u128(2);
    let dispatcher = Arc::new(MockDispatcher::new(HashMap::new()));
    let lifecycle = build_lifecycle(
        vec![api_upstream(b), api_upstream(a)],
        Default::default(),
        vec![],
        dispatcher.clone(),
        None,
    )
    .await;
    let request = || {
        public_post(
            "/v1/responses",
            json!({"model":"new-model","input":"hi","store":false}),
        )
    };
    let holder = lifecycle.dynamic_view();
    let view = holder.load();
    let support = &view.model_support;
    support.observe_catalog(&api_upstream(b), &json!({"data":[{"id":"new-model"}]}), NOW);
    assert_eq!(send(&lifecycle, request()).await.0, StatusCode::OK);
    support.observe_catalog(&api_upstream(a), &json!({"data":[{"id":"unrelated"}]}), NOW);
    assert_eq!(send(&lifecycle, request()).await.0, StatusCode::OK);
    support.observe_catalog(&api_upstream(a), &json!({"data":[{"id":"new-model"}]}), NOW);
    assert_eq!(send(&lifecycle, request()).await.0, StatusCode::OK);
    assert_eq!(dispatcher.seen_upstreams(), [a, b, a]);
}

#[tokio::test]
async fn explicit_model_rejection_isolated_to_that_upstream_and_operation() {
    let a = Uuid::from_u128(1);
    let b = Uuid::from_u128(2);
    let dispatcher = Arc::new(MockDispatcher::new(HashMap::from([(
        a,
        vec![MockReply::Json(
            StatusCode::NOT_FOUND,
            json!({"error":{"code":"model_not_found","param":"model","message":"not found"}}),
        )],
    )])));
    let lifecycle = build_lifecycle(
        vec![api_upstream(a), api_upstream(b)],
        Default::default(),
        vec![],
        dispatcher.clone(),
        None,
    )
    .await;
    let request = |model| {
        public_post(
            "/v1/responses",
            json!({"model":model,"input":"hi","store":false}),
        )
    };
    assert_eq!(
        send(&lifecycle, request("missing")).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(send(&lifecycle, request("missing")).await.0, StatusCode::OK);
    assert_eq!(send(&lifecycle, request("other")).await.0, StatusCode::OK);
    assert_eq!(dispatcher.seen_upstreams(), [a, b, a]);
}

async fn build_lifecycle(
    upstreams: Vec<UpstreamRecord>,
    cache: CodexModelCatalogCache,
    allowed_models: Vec<String>,
    dispatcher: Arc<MockDispatcher>,
    bus: Option<&TestLifecycleBus>,
) -> Lifecycle {
    let patterns = if allowed_models.is_empty() {
        vec!["*".to_owned()]
    } else {
        allowed_models
    };
    let pipeline = Arc::new(RouterPipelineCache {
        user_filters: Vec::new(),
        terminal: TerminalStrategy::FirstPick,
        provider_filters: None,
        instantiation_error: None,
    });
    let principal_view = Arc::new(PrincipalView::for_tests(
        PRINCIPAL,
        true,
        patterns,
        Vec::new(),
        HashMap::from([(
            PRINCIPAL.to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        )]),
    ));
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(DummySignerFactory))
        .principal_view(principal_view)
        .upstream_status_snapshot(Arc::new(UpstreamStatusSnapshot::default()))
        .codex_model_catalog_cache(Arc::new(RwLock::new(cache)))
        .upstream_records(upstreams)
        .build();

    let clock = Arc::new(TestClock::new_at_secs(NOW));
    let affinity_store = Arc::new(
        cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
            .await
            .expect("sqlite in-memory"),
    );
    cc_lb_storage_api::MetaStore::initialize(affinity_store.as_ref())
        .await
        .unwrap();
    for record in view
        .upstreams_snapshot()
        .iter()
        .filter(|r| r.kind == UpstreamKind::OpenaiApiKey)
    {
        cc_lb_storage_api::UpstreamStore::create(
            affinity_store.as_ref(),
            cc_lb_storage_api::UpstreamCreate {
                id: record.id,
                name: record.name.clone(),
                kind: record.kind,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: None,
            },
        )
        .await
        .unwrap();
    }
    let mut lifecycle = Lifecycle::new_with_dynamic_view(
        managed_authn(PRINCIPAL),
        Arc::new(DynamicViewHolder::new(view)),
        dispatcher,
        LifecycleConfig::default(),
        clock,
    )
    .with_upstream_affinity_store(affinity_store);
    if let Some(bus) = bus {
        lifecycle = lifecycle.with_event_bus(bus.bus_arc());
    }
    lifecycle
}

async fn send(lifecycle: &Lifecycle, req: Request<Bytes>) -> (StatusCode, http::HeaderMap, Bytes) {
    let auth = lifecycle
        .authenticate(req.headers())
        .await
        .expect("request authenticates");
    let resp = lifecycle
        .handle(req, &auth)
        .await
        .expect("lifecycle handles request");
    collect_body(resp).await
}

#[tokio::test]
async fn ultrafast_routing_prefers_pro200_and_failover_cascades_pro200_to_pro100_with_sent_fallback_guard()
 {
    let prolite = Uuid::from_u128(1);
    let pro_a = Uuid::from_u128(2);
    let pro_b = Uuid::from_u128(3);

    // Put prolite first in upstream list so FirstPick without soft-prefer would choose prolite.
    let upstreams = vec![
        oauth_upstream(prolite, "ChatGPT Pro 100"),
        oauth_upstream(pro_a, "ChatGPT Pro 200 A"),
        oauth_upstream(pro_b, "ChatGPT Pro 200 B"),
    ];

    let mut cache = CodexModelCatalogCache::default();
    cache.set_plan(prolite, Some("prolite".to_owned()));
    cache.set_plan(pro_a, Some("pro".to_owned()));
    cache.set_plan(pro_b, Some("pro".to_owned()));
    for id in [pro_a, pro_b] {
        cache.upsert_snapshot(
            parse_codex_models_snapshot(
                id,
                None,
                "https://chatgpt.com/backend-api/codex".to_owned(),
                NOW,
                &json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority", "ultrafast"]}]}),
            )
            .expect("pro snap"),
        );
    }
    cache.upsert_snapshot(
        parse_codex_models_snapshot(
            prolite,
            None,
            "https://chatgpt.com/backend-api/codex".to_owned(),
            NOW,
            &json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority"]}]}),
        )
        .expect("prolite snap"),
    );

    // Pro A returns 429, Pro B returns 429, Prolite returns 200 with service_tier="default".
    let dispatcher = Arc::new(MockDispatcher::new(HashMap::from([
        (pro_a, vec![MockReply::RateLimit]),
        (pro_b, vec![MockReply::RateLimit]),
        (
            prolite,
            vec![MockReply::Json(
                StatusCode::OK,
                json!({
                    "object": "response",
                    "status": "completed",
                    "service_tier": "default",
                    "usage": {"input_tokens": 50, "output_tokens": 20, "total_tokens": 70}
                }),
            )],
        ),
    ])));
    let bus = TestLifecycleBus::new();
    let mut rx = bus.bus.subscribe_lifecycle();
    let lifecycle = build_lifecycle(
        upstreams,
        cache,
        Vec::new(),
        Arc::clone(&dispatcher),
        Some(&bus),
    )
    .await;

    let mut req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("x-api-key", managed_api_key())
        .header(CONTENT_TYPE, "application/json")
        .body(Bytes::from_static(
            br#"{"model":"gpt-6.2-sol","service_tier":"ultrafast","store":false,"input":"hi"}"#,
        ))
        .expect("request");
    req.extensions_mut()
        .insert(cc_lb_engine::ProviderScope(cc_lb_domain::Provider::Openai));
    req.extensions_mut()
        .insert(cc_lb_engine::CodexBackendSurface);

    let (status, _headers, body) = send(&lifecycle, req).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "unexpected status with seen={:?} body={}",
        dispatcher.seen_upstreams(),
        String::from_utf8_lossy(&body)
    );
    // Exact cascade order: Pro A -> Pro B -> Prolite (soft-prefer fallback).
    assert_eq!(dispatcher.seen_upstreams(), vec![pro_a, pro_b, prolite]);

    // SentFallback guard: Prolite does not support ultrafast, so response service_tier="default"
    // must NOT be promoted to "ultrafast".
    let mut observed_tier = None;
    while let Ok(event) = rx.try_recv() {
        if let LifecycleEvent::UsageObserved { usage, .. } = event {
            observed_tier = usage.service_tier;
        }
    }
    assert_eq!(observed_tier.as_deref(), Some("default"));
}

#[tokio::test]
async fn codex_and_public_models_endpoints_return_principal_scoped_union_without_upstream_call() {
    let prolite = Uuid::new_v4();
    let pro = Uuid::new_v4();
    let upstreams = vec![
        oauth_upstream(prolite, "ChatGPT Pro 100"),
        oauth_upstream(pro, "ChatGPT Pro 200"),
    ];

    let mut cache = CodexModelCatalogCache::default();
    cache.set_plan(prolite, Some("prolite".to_owned()));
    cache.set_plan(pro, Some("pro".to_owned()));
    cache.upsert_snapshot(
        parse_codex_models_snapshot(
            pro,
            None,
            "https://chatgpt.com/backend-api/codex".to_owned(),
            NOW,
            &json!({
                "models": [
                    {"slug": "gpt-6.2-sol", "service_tiers": ["priority", "ultrafast"]},
                    {"slug": "gpt-blocked", "service_tiers": ["ultrafast"]}
                ]
            }),
        )
        .expect("pro snap"),
    );
    cache.upsert_snapshot(
        parse_codex_models_snapshot(
            prolite,
            None,
            "https://chatgpt.com/backend-api/codex".to_owned(),
            NOW,
            &json!({
                "models": [
                    {"slug": "gpt-6.2-sol", "service_tiers": ["priority"]},
                    {"slug": "gpt-6.1-mini", "service_tiers": ["priority"]}
                ]
            }),
        )
        .expect("prolite snap"),
    );

    let dispatcher = Arc::new(MockDispatcher::new(HashMap::new()));
    let lifecycle = build_lifecycle(
        upstreams,
        cache,
        vec!["gpt-6.*".to_owned()],
        Arc::clone(&dispatcher),
        None,
    )
    .await;

    // 1. Native Codex /models returns merged models + service_tiers filtered by allowlist.
    let mut codex_req = Request::builder()
        .method("GET")
        .uri("/v1/models?client_version=0.171.0")
        .header("x-api-key", managed_api_key())
        .body(Bytes::new())
        .expect("codex models req");
    codex_req
        .extensions_mut()
        .insert(cc_lb_engine::ProviderScope(cc_lb_domain::Provider::Openai));
    codex_req
        .extensions_mut()
        .insert(cc_lb_engine::CodexBackendSurface);
    let (codex_status, codex_headers, codex_bytes) = send(&lifecycle, codex_req).await;
    assert_eq!(codex_status, StatusCode::OK);
    assert!(codex_headers.get("etag").is_none());
    let codex_body: Value = serde_json::from_slice(&codex_bytes).expect("json");
    let models = codex_body["models"].as_array().expect("models");
    let slugs: Vec<&str> = models.iter().filter_map(|m| m["slug"].as_str()).collect();
    assert_eq!(slugs, vec!["gpt-6.2-sol", "gpt-6.1-mini"]);
    assert_eq!(models[0]["service_tiers"], json!(["priority", "ultrafast"]));

    // 2. Public /openai/v1/models returns OpenAI list format from the same union.
    let mut pub_req = Request::builder()
        .method("GET")
        .uri("/v1/models")
        .header("x-api-key", managed_api_key())
        .body(Bytes::new())
        .expect("pub models req");
    pub_req
        .extensions_mut()
        .insert(cc_lb_engine::ProviderScope(cc_lb_domain::Provider::Openai));
    let (pub_status, _pub_headers, pub_bytes) = send(&lifecycle, pub_req).await;
    assert_eq!(pub_status, StatusCode::OK);
    let pub_body: Value = serde_json::from_slice(&pub_bytes).expect("json");
    assert_eq!(pub_body["object"], json!("list"));
    let pub_ids: Vec<&str> = pub_body["data"]
        .as_array()
        .expect("data")
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert_eq!(pub_ids, vec!["gpt-6.2-sol", "gpt-6.1-mini"]);

    // 3. Disallowed model on /openai/v1/models/{id} returns 404.
    let mut denied_req = Request::builder()
        .method("GET")
        .uri("/v1/models/gpt-blocked")
        .header("x-api-key", managed_api_key())
        .body(Bytes::new())
        .expect("denied req");
    denied_req
        .extensions_mut()
        .insert(cc_lb_engine::ProviderScope(cc_lb_domain::Provider::Openai));
    let (denied_status, _headers, _bytes) = send(&lifecycle, denied_req).await;
    assert_eq!(denied_status, StatusCode::NOT_FOUND);

    // None of the warm catalog requests hit any upstream.
    assert!(dispatcher.seen_upstreams().is_empty());
}

#[tokio::test]
async fn cold_start_models_request_forwards_to_pro_plan_first() {
    let prolite = Uuid::new_v4();
    let pro = Uuid::new_v4();
    let upstreams = vec![
        oauth_upstream(prolite, "ChatGPT Pro 100"),
        oauth_upstream(pro, "ChatGPT Pro 200"),
    ];
    let mut cache = CodexModelCatalogCache::default();
    cache.set_plan(prolite, Some("prolite".to_owned()));
    cache.set_plan(pro, Some("pro".to_owned()));

    let dispatcher = Arc::new(MockDispatcher::new(HashMap::from([(
        pro,
        vec![MockReply::Json(
            StatusCode::OK,
            json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority", "ultrafast"]}]}),
        )],
    )])));
    let lifecycle =
        build_lifecycle(upstreams, cache, Vec::new(), Arc::clone(&dispatcher), None).await;

    let mut req = Request::builder()
        .method("GET")
        .uri("/v1/models?client_version=0.171.0")
        .header("x-api-key", managed_api_key())
        .body(Bytes::new())
        .expect("req");
    req.extensions_mut()
        .insert(cc_lb_engine::ProviderScope(cc_lb_domain::Provider::Openai));
    req.extensions_mut()
        .insert(cc_lb_engine::CodexBackendSurface);
    let (status, _headers, _bytes) = send(&lifecycle, req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dispatcher.seen_upstreams(), vec![pro]);
}

#[tokio::test]
async fn mixed_warm_and_cold_models_request_warms_cold_upstream_and_returns_union() {
    let prolite = Uuid::from_u128(10);
    let pro = Uuid::from_u128(11);
    let upstreams = vec![
        oauth_upstream(prolite, "ChatGPT Pro 100"),
        oauth_upstream(pro, "ChatGPT Pro 200"),
    ];

    // Prolite is already warm, while Pro 200 is cold.
    let mut cache = CodexModelCatalogCache::default();
    cache.set_plan(prolite, Some("prolite".to_owned()));
    cache.set_plan(pro, Some("pro".to_owned()));
    cache.upsert_snapshot(
        parse_codex_models_snapshot(
            prolite,
            None,
            "https://chatgpt.com/backend-api/codex".to_owned(),
            NOW,
            &json!({
                "models": [
                    {"slug": "gpt-6.2-sol", "service_tiers": ["priority"]},
                    {"slug": "gpt-6.1-mini", "service_tiers": ["priority"]}
                ]
            }),
        )
        .expect("prolite snap"),
    );

    let dispatcher = Arc::new(MockDispatcher::new(HashMap::from([(
        pro,
        vec![MockReply::Json(
            StatusCode::OK,
            json!({
                "models": [
                    {"slug": "gpt-6.2-sol", "service_tiers": ["priority", "ultrafast"]},
                    {"slug": "gpt-6.2-pro-only", "service_tiers": ["ultrafast"]}
                ]
            }),
        )],
    )])));
    let lifecycle =
        build_lifecycle(upstreams, cache, Vec::new(), Arc::clone(&dispatcher), None).await;

    // 1. First request forwards to the cold Pro 200, warms it, and returns the union of BOTH.
    let mut req1 = Request::builder()
        .method("GET")
        .uri("/v1/models?client_version=0.171.0")
        .header("x-api-key", managed_api_key())
        .body(Bytes::new())
        .expect("req1");
    req1.extensions_mut()
        .insert(cc_lb_engine::ProviderScope(cc_lb_domain::Provider::Openai));
    req1.extensions_mut()
        .insert(cc_lb_engine::CodexBackendSurface);
    let (status1, headers1, bytes1) = send(&lifecycle, req1).await;
    assert_eq!(status1, StatusCode::OK);
    assert!(headers1.get("etag").is_none());
    assert_eq!(dispatcher.seen_upstreams(), vec![pro]);
    let body1: Value = serde_json::from_slice(&bytes1).expect("json");
    let models1 = body1["models"].as_array().expect("models");
    let slugs1: Vec<&str> = models1.iter().filter_map(|m| m["slug"].as_str()).collect();
    assert_eq!(
        slugs1,
        vec!["gpt-6.2-sol", "gpt-6.2-pro-only", "gpt-6.1-mini"]
    );
    assert_eq!(
        models1[0]["service_tiers"],
        json!(["priority", "ultrafast"])
    );

    // Hot path must not mutate the shared cache (scheduler owns fenced writes).
    assert!(
        !lifecycle
            .dynamic_view()
            .load()
            .codex_model_catalog_cache
            .read()
            .has_fresh_snapshot(pro, NOW)
    );
}

#[tokio::test]
async fn unauthenticated_models_request_rejects_before_catalog_union() {
    let pro = Uuid::new_v4();
    let upstreams = vec![oauth_upstream(pro, "ChatGPT Pro 200")];
    let mut cache = CodexModelCatalogCache::default();
    cache.upsert_snapshot(
        parse_codex_models_snapshot(
            pro,
            None,
            "https://chatgpt.com/backend-api/codex".to_owned(),
            NOW,
            &json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["ultrafast"]}]}),
        )
        .expect("snap"),
    );

    let dispatcher = Arc::new(MockDispatcher::new(HashMap::new()));
    let lifecycle =
        build_lifecycle(upstreams, cache, Vec::new(), Arc::clone(&dispatcher), None).await;

    let req = Request::builder()
        .method("GET")
        .uri("/v1/models?client_version=0.171.0")
        .body(Bytes::new())
        .expect("req");
    let auth_result = lifecycle.authenticate(req.headers()).await;
    assert!(auth_result.is_err());
    assert!(dispatcher.seen_upstreams().is_empty());
}
