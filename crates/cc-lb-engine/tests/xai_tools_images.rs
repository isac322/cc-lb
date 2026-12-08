use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use bytes::Bytes;
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::limit_engine::LimitEngine;
use cc_lb_control::api_keys::principal_view::{DialectCache, PrincipalView, RouterPipelineCache};
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder, RequestEventBus};
use cc_lb_domain::{Provider, TerminalStrategy, Upstream};
use cc_lb_engine::{
    ApiKeyAwareSignerFactory, DispatchError, Lifecycle, LifecycleConfig, LimitCostEstimator,
    ProviderScope, UpstreamDispatch,
};
use cc_lb_lifecycle::LifecycleEvent;
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_storage_api::{
    KeyStatus, StoredApiKeyRecord, UpstreamAffinityBinding, UpstreamAffinityKey,
    UpstreamAffinityKind, UpstreamAffinityStore,
};
use cc_lb_upstream::{
    RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError, SignerFactory,
    SigningCapability, UpstreamError,
};
use http::{HeaderValue, Request, Response, StatusCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;

use crate::common::{
    TestAuthn, TestLifecycleBus, TestState, collect_body, managed_api_key,
    with_static_limit_subject,
};

const PRINCIPAL: &str = "principal-test";
const NOW: u64 = 1_700_000_000;

type ReplySpec = (StatusCode, &'static str, Bytes);
type TestLimits = (
    Arc<LimitEngine>,
    Vec<Limit>,
    Option<Arc<dyn LimitCostEstimator>>,
);

#[derive(Clone)]
struct ScriptedUpstream {
    record: UpstreamRecord,
    replies: Vec<ReplySpec>,
}

impl ScriptedUpstream {
    fn new(id: u128, name: &str, kind: UpstreamKind, base_url: Option<&str>) -> Self {
        Self {
            record: UpstreamRecord {
                id: Uuid::from_u128(id),
                name: name.to_owned(),
                kind,
                base_url: base_url.map(|u| Url::parse(u).expect("valid test URL")),
                enabled: true,
                revision: 1,
                ..UpstreamRecord::default()
            },
            replies: Vec::new(),
        }
    }

    fn with_replies(mut self, replies: Vec<ReplySpec>) -> Self {
        self.replies = replies;
        self
    }

    fn with_last_apply_error(mut self, err: &str) -> Self {
        self.record.last_apply_error = Some(err.to_owned());
        self
    }
}

struct RecordingXaiDispatch {
    queues: Mutex<HashMap<String, Vec<ReplySpec>>>,
    calls: Mutex<Vec<(String, String, Bytes)>>,
}

impl RecordingXaiDispatch {
    fn new(upstreams: &[ScriptedUpstream]) -> Self {
        let mut queues = HashMap::new();
        for u in upstreams {
            let host = u
                .record
                .base_url
                .as_ref()
                .and_then(Url::host_str)
                .unwrap_or(if u.record.kind == UpstreamKind::XaiOauth {
                    "cli-chat-proxy.grok.com"
                } else {
                    "api.x.ai"
                })
                .to_owned();
            queues.insert(host, u.replies.clone());
        }
        Self {
            queues: Mutex::new(queues),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<(String, String, Bytes)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl UpstreamDispatch for RecordingXaiDispatch {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let host = request.url().host_str().unwrap_or_default().to_owned();
        let path = request.url().path().to_owned();
        self.calls
            .lock()
            .unwrap()
            .push((host.clone(), path, request.body().clone()));
        let (status, content_type, body) = {
            let mut guard = self.queues.lock().unwrap();
            let queue = guard.entry(host).or_default();
            if queue.is_empty() {
                (
                    StatusCode::OK,
                    "application/json",
                    Bytes::from_static(br#"{"id":"resp_ok","status":"completed"}"#),
                )
            } else {
                queue.remove(0)
            }
        };
        let mut response = Response::new(Body::from(body));
        *response.status_mut() = status;
        response.headers_mut().insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static(content_type),
        );
        Ok(response)
    }
}

struct StubSigner;

#[async_trait]
impl Signer for StubSigner {
    async fn sign(
        &self,
        request: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        Ok(SignedRequest::from_shaped(request, capability))
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }
}

struct StubSignerFactory;

impl ApiKeyAwareSignerFactory for StubSignerFactory {
    fn with_router_choice(&self, _upstream_name: String) -> Arc<dyn SignerFactory> {
        Arc::new(Self)
    }
}

#[async_trait]
impl SignerFactory for StubSignerFactory {
    async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        Ok(Arc::new(StubSigner))
    }
}

#[derive(Default)]
struct InMemoryAffinityStore {
    bindings: Mutex<HashMap<UpstreamAffinityKey, UpstreamAffinityBinding>>,
}

#[async_trait]
impl UpstreamAffinityStore for InMemoryAffinityStore {
    async fn resolve_upstream_affinities(
        &self,
        keys: &[UpstreamAffinityKey],
        _now_unix_secs: u64,
        _ttl_secs: u64,
    ) -> cc_lb_storage_api::StorageResult<Vec<UpstreamAffinityBinding>> {
        let guard = self.bindings.lock().unwrap();
        Ok(keys.iter().filter_map(|k| guard.get(k).cloned()).collect())
    }

    async fn bind_upstream_affinities(
        &self,
        bindings: &[UpstreamAffinityBinding],
        _now_unix_secs: u64,
        _ttl_secs: u64,
    ) -> cc_lb_storage_api::StorageResult<()> {
        let mut guard = self.bindings.lock().unwrap();
        for b in bindings {
            guard.insert(b.key.clone(), b.clone());
        }
        Ok(())
    }

    async fn read_upstream_owner_epoch(
        &self,
        _upstream_id: Uuid,
        _revision: u64,
    ) -> cc_lb_storage_api::StorageResult<Option<u64>> {
        Ok(Some(0))
    }

    async fn purge_expired_upstream_affinities(
        &self,
        _now_unix_secs: u64,
        _grace_secs: u64,
        _limit: usize,
    ) -> cc_lb_storage_api::StorageResult<u64> {
        Ok(0)
    }
}

struct FixedImagePriceEstimator {
    unit_price_micros: Option<i64>,
}

impl LimitCostEstimator for FixedImagePriceEstimator {
    fn estimate_max(
        &self,
        _model: &str,
        _max_input: u64,
        _max_output: u64,
        _service_tier: Option<&str>,
    ) -> Option<i64> {
        Some(1)
    }

    fn estimate_max_with_local_cache(
        &self,
        _model: &str,
        _input: cc_lb_pricing::LocalCacheInputEstimate,
        _max_output: u64,
        _service_tier: Option<&str>,
    ) -> Option<i64> {
        Some(1)
    }

    fn estimate_xai_image_generation(
        &self,
        _model: &str,
        image_count: u64,
        _quality: Option<&str>,
        _resolution: Option<&str>,
        _size: Option<&str>,
    ) -> Option<i64> {
        let unit = self.unit_price_micros?;
        Some(unit.saturating_mul(i64::try_from(image_count).unwrap_or(i64::MAX)))
    }
}

struct CatalogImagePriceEstimator {
    catalog: Arc<cc_lb_pricing::PriceCatalog>,
}

impl LimitCostEstimator for CatalogImagePriceEstimator {
    fn estimate_max(
        &self,
        _model: &str,
        _max_input: u64,
        _max_output: u64,
        _service_tier: Option<&str>,
    ) -> Option<i64> {
        Some(1)
    }

    fn estimate_max_with_local_cache(
        &self,
        _model: &str,
        _input: cc_lb_pricing::LocalCacheInputEstimate,
        _max_output: u64,
        _service_tier: Option<&str>,
    ) -> Option<i64> {
        Some(1)
    }

    fn estimate_xai_image_generation(
        &self,
        model: &str,
        image_count: u64,
        quality: Option<&str>,
        resolution: Option<&str>,
        size: Option<&str>,
    ) -> Option<i64> {
        self.catalog
            .estimate_xai_image_generation(model, image_count, quality, resolution, size)
            .map(|cost| i64::try_from(cost).unwrap_or(i64::MAX))
    }
}

fn build_lifecycle(
    upstreams: Vec<ScriptedUpstream>,
    affinity_store: Option<Arc<dyn UpstreamAffinityStore>>,
    bus: Option<&TestLifecycleBus>,
    limits: Option<TestLimits>,
) -> (Lifecycle, Arc<RecordingXaiDispatch>) {
    let dispatch = Arc::new(RecordingXaiDispatch::new(&upstreams));
    let state = TestState::default();
    let (limit_engine, default_limits, cost_estimator) = match limits {
        Some((engine, lims, est)) => (Some(engine), lims, est),
        None => (None, Vec::new(), None),
    };
    let pipeline = Arc::new(RouterPipelineCache::empty(TerminalStrategy::FirstPick));
    let principal_view = Arc::new(PrincipalView::for_tests(
        PRINCIPAL,
        true,
        vec!["*".to_owned()],
        default_limits,
        HashMap::from([(
            PRINCIPAL.to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        )]),
    ));
    let authn = TestAuthn::with_principal_view(state, principal_view.clone());
    let records: Vec<UpstreamRecord> = upstreams.iter().map(|u| u.record.clone()).collect();
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(StubSignerFactory))
        .principal_view(principal_view)
        .upstream_records(records)
        .build();
    let view_holder = Arc::new(DynamicViewHolder::new(view));
    let mut lifecycle = Lifecycle::new_with_dynamic_view(
        authn.authn,
        view_holder,
        dispatch.clone(),
        LifecycleConfig {
            upstream_affinity_ttl: Duration::from_secs(3600),
            ..LifecycleConfig::default()
        },
        Arc::new(cc_lb_clock::TestClock::new_at_secs(NOW)),
    );
    if let Some(store) = affinity_store {
        lifecycle = lifecycle.with_upstream_affinity_store(store);
    }
    if let Some(bus) = bus {
        lifecycle = lifecycle.with_event_bus(bus.bus.clone());
    }
    if let Some(engine) = limit_engine {
        lifecycle = with_static_limit_subject(
            lifecycle,
            engine,
            PRINCIPAL.to_owned(),
            "test-limit-key".to_owned(),
            StoredApiKeyRecord {
                key_hash_b64: "test-limit-key".to_owned(),
                status: KeyStatus::Active,
                ..Default::default()
            },
        );
    }
    if let Some(est) = cost_estimator {
        lifecycle = lifecycle.with_limit_cost_estimator(est);
    }
    (lifecycle, dispatch)
}

async fn send_xai_raw(
    lifecycle: &Lifecycle,
    method: &str,
    path: &str,
    bytes: Bytes,
) -> (StatusCode, Value) {
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header("x-api-key", managed_api_key())
        .body(bytes)
        .unwrap();
    req.extensions_mut().insert(ProviderScope(Provider::Xai));
    let auth = lifecycle.authenticate(req.headers()).await.expect("auth");
    let resp = lifecycle.handle(req, &auth).await.expect("handle");
    let status = resp.status();
    let (_, _, raw) = collect_body(resp).await;
    let parsed = serde_json::from_slice(&raw)
        .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&raw).into_owned()}));
    (status, parsed)
}

async fn send_xai(
    lifecycle: &Lifecycle,
    method: &str,
    path: &str,
    body: Value,
) -> (StatusCode, Value) {
    let bytes = if method == "GET" {
        Bytes::new()
    } else {
        Bytes::from(serde_json::to_vec(&body).unwrap())
    };
    send_xai_raw(lifecycle, method, path, bytes).await
}

#[tokio::test]
async fn xai_external_resources_pre_availability_single_owner_and_conflict() {
    // 1. Two host-eligible upstreams where one is temporarily unroutable -> still 409 Conflict!
    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(
                1,
                "xai-a",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            ),
            ScriptedUpstream::new(
                2,
                "xai-b",
                UpstreamKind::XaiOauth,
                Some("https://us-east-1.api.x.ai/"),
            )
            .with_last_apply_error("status_401"),
            // Default cli-chat-proxy xai_oauth is ineligible and excluded from owner count.
            ScriptedUpstream::new(3, "xai-cli", UpstreamKind::XaiOauth, None),
        ],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        None,
    );

    for (path, body) in [
        (
            "/v1/responses",
            json!({"model": "grok-4.7", "tools": [{"type": "collections_search", "collection_ids": ["col_1"]}], "input": "hi"}),
        ),
        (
            "/v1/responses",
            json!({"model": "grok-4.7", "tools": [{"type": "attachment_search"}], "input": "hi"}),
        ),
        (
            "/v1/responses",
            json!({"model": "grok-4.7", "input": [{"role": "user", "content": [{"type": "input_file", "file_id": "file_1"}]}]}),
        ),
        (
            "/v1/chat/completions",
            json!({"model": "grok-4.7", "messages": [{"role": "user", "content": [{"type": "file", "file": {"file_id": "file_2"}}]}]}),
        ),
    ] {
        let (status, err) = send_xai(&lifecycle, "POST", path, body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{path}: {err}");
        assert_eq!(err["error"]["type"], "upstream_affinity_unavailable");
        assert!(
            err["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("xAI"),
            "must use xAI-specific single-owner message: {err}"
        );
        assert!(
            !err["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .contains("OpenAI"),
            "must NOT reuse OpenAI wording: {err}"
        );
    }
    assert!(
        dispatch.calls().is_empty(),
        "ambiguous external resource must never dispatch"
    );

    // 2. One host-eligible upstream + one cli-chat-proxy xai_oauth -> pins to sole owner,
    //    and FailoverRouter.enabled = false prevents fallback even if sole owner fails.
    let (lifecycle_single, dispatch_single) = build_lifecycle(
        vec![
            ScriptedUpstream::new(
                1,
                "xai-a",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            )
            .with_replies(vec![(
                StatusCode::TOO_MANY_REQUESTS,
                "application/json",
                Bytes::from_static(br#"{"error":"rate_limited"}"#),
            )]),
            ScriptedUpstream::new(3, "xai-cli", UpstreamKind::XaiOauth, None),
        ],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        None,
    );
    let (status, _) = send_xai(
        &lifecycle_single,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "tools": [{"type": "collections_search", "collection_ids": ["col_1"]}], "input": "hi"}),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(dispatch_single.calls().len(), 1);
    assert_eq!(dispatch_single.calls()[0].0, "api.x.ai");

    // 3. Zero host-eligible upstreams (only cli-chat-proxy) -> 503 actionable error.
    let (lifecycle_none, dispatch_none) = build_lifecycle(
        vec![ScriptedUpstream::new(
            3,
            "xai-cli",
            UpstreamKind::XaiOauth,
            None,
        )],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        None,
    );
    let (status, err) = send_xai(
        &lifecycle_none,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "tools": [{"type": "attachment_search"}], "input": "hi"}),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("api.x.ai")
    );
    assert!(dispatch_none.calls().is_empty());
}

#[tokio::test]
async fn xai_external_resources_honors_existing_previous_response_id_owner() {
    let store = Arc::new(InMemoryAffinityStore::default());
    let key = UpstreamAffinityKey {
        principal_id: PRINCIPAL.to_owned(),
        provider: "xai".to_owned(),
        kind: UpstreamAffinityKind::OpenaiResponseId,
        value_sha256: Sha256::digest(b"resp_owned_by_a").into(),
    };
    store
        .bind_upstream_affinities(
            &[UpstreamAffinityBinding {
                key,
                upstream_id: Uuid::from_u128(1),
                owner_epoch: 0,
                observed_at_unix_secs: NOW,
                expires_at_unix_secs: None,
            }],
            NOW,
            3600,
        )
        .await
        .unwrap();

    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(
                1,
                "xai-a",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            ),
            ScriptedUpstream::new(
                2,
                "xai-b",
                UpstreamKind::XaiOauth,
                Some("https://us-east-1.api.x.ai/"),
            ),
        ],
        Some(store),
        None,
        None,
    );
    let (status, _) = send_xai(
        &lifecycle,
        "POST",
        "/v1/responses",
        json!({
            "model": "grok-4.7",
            "previous_response_id": "resp_owned_by_a",
            "tools": [{"type": "collections_search", "collection_ids": ["col_1"]}],
            "input": "continue"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dispatch.calls().len(), 1);
    assert_eq!(dispatch.calls()[0].0, "api.x.ai");
}

#[tokio::test]
async fn xai_store_true_excludes_cli_chat_proxy_and_allows_api_host_failover() {
    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(1, "xai-cli", UpstreamKind::XaiOauth, None),
            ScriptedUpstream::new(
                2,
                "xai-api-1",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            )
            .with_replies(vec![(
                StatusCode::TOO_MANY_REQUESTS,
                "application/json",
                Bytes::from_static(br#"{"error":"rate_limited"}"#),
            )]),
            ScriptedUpstream::new(
                3,
                "xai-oauth-api",
                UpstreamKind::XaiOauth,
                Some("https://us-east-1.api.x.ai/"),
            ),
        ],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        None,
    );
    let (status, _) = send_xai(
        &lifecycle,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "store": true, "input": "hello"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let calls = dispatch.calls();
    let hosts: Vec<&str> = calls.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(hosts, vec!["api.x.ai", "us-east-1.api.x.ai"]);

    // 0 host-eligible upstreams -> explicit actionable error
    let (lifecycle_cli_only, dispatch_cli) = build_lifecycle(
        vec![ScriptedUpstream::new(
            1,
            "xai-cli",
            UpstreamKind::XaiOauth,
            None,
        )],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        None,
    );
    let (status, err) = send_xai(
        &lifecycle_cli_only,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "store": true, "input": "hello"}),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("store: true")
    );
    assert!(dispatch_cli.calls().is_empty());
}

#[tokio::test]
async fn xai_stateless_tools_use_soft_affinity_and_allow_failover() {
    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(1, "xai-cli", UpstreamKind::XaiOauth, None).with_replies(vec![(
                StatusCode::TOO_MANY_REQUESTS,
                "application/json",
                Bytes::from_static(br#"{"error":"rate_limited"}"#),
            )]),
            ScriptedUpstream::new(
                2,
                "xai-api",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            ),
        ],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        None,
    );
    let body = Bytes::from(
        serde_json::to_vec(&json!({
            "model": "grok-4.7",
            "store": false,
            "agent_count": 3,
            "tools": [
                {"type": "web_search"},
                {"type": "x_search"},
                {"type": "code_execution"},
                {"type": "mcp", "server_label": "docs"}
            ],
            "input": "search"
        }))
        .unwrap(),
    );
    let mut req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("x-api-key", managed_api_key())
        .header("x-grok-conv-id", "conv-soft-1")
        .body(body.clone())
        .unwrap();
    req.extensions_mut().insert(ProviderScope(Provider::Xai));
    let auth = lifecycle.authenticate(req.headers()).await.unwrap();
    let resp = lifecycle.handle(req, &auth).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let _ = collect_body(resp).await;
    assert_eq!(
        dispatch
            .calls()
            .iter()
            .map(|c| c.0.as_str())
            .collect::<Vec<_>>(),
        vec!["cli-chat-proxy.grok.com", "api.x.ai"]
    );

    // Next turn with same x-grok-conv-id softly steers to api.x.ai directly.
    let mut req2 = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("x-api-key", managed_api_key())
        .header("x-grok-conv-id", "conv-soft-1")
        .body(body)
        .unwrap();
    req2.extensions_mut().insert(ProviderScope(Provider::Xai));
    let auth2 = lifecycle.authenticate(req2.headers()).await.unwrap();
    let resp2 = lifecycle.handle(req2, &auth2).await.unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let _ = collect_body(resp2).await;
    assert_eq!(dispatch.calls().len(), 3);
    assert_eq!(dispatch.calls()[2].0, "api.x.ai");
}

#[tokio::test]
async fn xai_sync_image_proxy_routing_deferred_rejection_and_events() {
    let bus = TestLifecycleBus::new();
    let mut events = bus.bus.subscribe_lifecycle();
    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(1, "xai-cli", UpstreamKind::XaiOauth, None),
            ScriptedUpstream::new(2, "xai-api", UpstreamKind::XaiApiKey, Some("https://api.x.ai/"))
                .with_replies(vec![
                    (
                        StatusCode::OK,
                        "application/json",
                        Bytes::from_static(
                            br#"{"data":[{"url":"https://img.x.ai/1.png"}],"usage":{"cost_in_usd_ticks":200000000}}"#,
                        ),
                    ),
                    (
                        StatusCode::OK,
                        "application/json",
                        Bytes::from_static(br#"{"models":[{"id":"grok-imagine-image"}]}"#),
                    ),
                ]),
        ],
        None,
        Some(&bus),
        None,
    );

    // 1. Deferred=true rejected pre-dispatch with 400 xAI error envelope + 1 event row.
    let (status, err) = send_xai(
        &lifecycle,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image", "prompt": "a fox", "deferred": true}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(err["error"]["type"], "invalid_request_error");
    assert!(dispatch.calls().is_empty());
    let mut terminated = 0;
    while let Ok(ev) = events.try_recv() {
        if matches!(ev, LifecycleEvent::RequestTerminated { .. }) {
            terminated += 1;
        }
    }
    assert_eq!(terminated, 1);

    // 2. Sync image generation routes only to api.x.ai.
    let (status, _) = send_xai(
        &lifecycle,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image", "prompt": "a fox"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dispatch.calls().len(), 1);
    assert_eq!(dispatch.calls()[0].0, "api.x.ai");
    assert_eq!(dispatch.calls()[0].1, "/v1/images/generations");

    // 3. Image generation models route only to api.x.ai.
    let (status, _) = send_xai(
        &lifecycle,
        "GET",
        "/v1/image-generation-models",
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dispatch.calls().len(), 2);
    assert_eq!(dispatch.calls()[1].0, "api.x.ai");
    assert_eq!(dispatch.calls()[1].1, "/v1/image-generation-models");

    // 4. Unsupported image edit/get stay 404 operation_not_supported.
    for (method, path) in [("POST", "/v1/images/edits"), ("GET", "/v1/images/img_1")] {
        let (status, err) = send_xai(&lifecycle, method, path, json!({})).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        assert_eq!(err["error"]["type"], "operation_not_supported");
    }
}

#[tokio::test]
async fn xai_image_generation_cost_usd_admission_and_large_b64_settlement() {
    let cost_limit = vec![Limit {
        kind: LimitKind::CostUsd,
        window_secs: 60,
        cap_micros: 50_000,
    }];

    // 1. Unknown unit price fails closed with 503 CostUnavailable.
    let engine_unknown = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(cc_lb_clock::SystemClock),
    );
    let (lc_unknown, dispatch_unknown) = build_lifecycle(
        vec![ScriptedUpstream::new(
            1,
            "xai-api",
            UpstreamKind::XaiApiKey,
            Some("https://api.x.ai/"),
        )],
        None,
        None,
        Some((
            engine_unknown,
            cost_limit.clone(),
            Some(Arc::new(FixedImagePriceEstimator {
                unit_price_micros: None,
            })),
        )),
    );
    let (status, err) = send_xai(
        &lc_unknown,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image", "prompt": "a cat", "n": 1}),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cost limits unavailable")
    );
    assert!(dispatch_unknown.calls().is_empty());

    // 2. Known unit price (20_000 micros): n=3 (60_000 > 50_000) fails closed, n=2 (40_000 <= 50_000) succeeds
    //    and prices large b64_json response via usage.cost_in_usd_ticks!
    let bus = TestLifecycleBus::new();
    let _pricing = cc_lb_pricing::spawn_lifecycle_pricing_subscriber(
        bus.bus.attach_lifecycle_pricing(64),
        bus.bus.clone(),
    );
    let mut events = bus.bus.subscribe_lifecycle();
    let large_b64 = "B".repeat(128 * 1024);
    let img_resp = Bytes::from(format!(
        r#"{{"data":[{{"b64_json":"{large_b64}"}}],"usage":{{"cost_in_usd_ticks":400000000}}}}"#
    ));
    let engine_known = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(cc_lb_clock::SystemClock),
    );
    let (lc_known, dispatch_known) = build_lifecycle(
        vec![
            ScriptedUpstream::new(
                1,
                "xai-api",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            )
            .with_replies(vec![(StatusCode::OK, "application/json", img_resp)]),
        ],
        None,
        Some(&bus),
        Some((
            engine_known,
            cost_limit,
            Some(Arc::new(FixedImagePriceEstimator {
                unit_price_micros: Some(20_000),
            })),
        )),
    );

    let (status_too_many, _) = send_xai(
        &lc_known,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image", "prompt": "a cat", "n": 3}),
    )
    .await;
    assert_eq!(status_too_many, StatusCode::TOO_MANY_REQUESTS);
    assert!(dispatch_known.calls().is_empty());

    let (status_ok, _) = send_xai(
        &lc_known,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image", "prompt": "a cat", "n": 2}),
    )
    .await;
    assert_eq!(status_ok, StatusCode::OK);
    assert_eq!(dispatch_known.calls().len(), 1);

    // Wait for PricingSubscriber to emit Priced(40_000 micros).
    let mut priced_total = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), events.recv()).await {
            Ok(Ok(LifecycleEvent::Priced { cost, .. })) => {
                priced_total = cost.total_micros;
                break;
            }
            Ok(Ok(_)) => continue,
            _ => break,
        }
    }
    assert_eq!(priced_total, Some(40_000));
}

#[tokio::test]
async fn xai_image_generation_matrix_pricing_admission_checks_quality_resolution_and_unbounded() {
    let clock = cc_lb_clock::TestClock::new_at_secs(NOW);
    let envelope = br#"{
        "language_models": {"models":[{"id":"grok-4","prompt_text_token_price":30000,"completion_text_token_price":150000}]},
        "image_generation_models": {
            "models": [
                {
                    "id": "grok-imagine-image-pro",
                    "pricing": [
                        {"quality": "medium", "resolution": "1k", "image_price": 200000000},
                        {"quality": "high", "resolution": "1k", "image_price": 400000000},
                        {"quality": "medium", "resolution": "2k", "image_price": 500000000},
                        {"quality": "high", "resolution": "2k", "image_price": 800000000}
                    ]
                },
                {
                    "id": "grok-imagine-image-unbounded",
                    "image_price": 200000000,
                    "pricing": [{"quality": "high", "unknown_axis": "x", "image_price": 400000000}]
                }
            ]
        }
    }"#;
    let overlay =
        cc_lb_pricing::parse_xai_catalog_overlay_json(envelope, &clock).expect("parse overlay");
    let catalog = cc_lb_pricing::PriceCatalog::new_empty();
    catalog.install_xai_overlay(overlay);

    // Budget cap = 30_000 micros:
    // - medium @ 1k (20_000) -> allowed (200)
    // - auto @ 1k (conservative max = 40_000 > 30_000) -> 429
    // - high @ 2k (80_000 > 30_000) -> 429
    // - unknown resolution 4k -> 503 CostUnavailable
    // - unbounded model -> 503 CostUnavailable (never falls back to image_price)
    let cost_limit = vec![Limit {
        kind: LimitKind::CostUsd,
        window_secs: 60,
        cap_micros: 30_000,
    }];
    let engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(cc_lb_clock::SystemClock),
    );
    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(
                1,
                "xai-api",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            )
            .with_replies(vec![(
                StatusCode::OK,
                "application/json",
                Bytes::from_static(br#"{"data":[{"url":"https://img.x.ai/ok.png"}]}"#),
            )]),
        ],
        None,
        None,
        Some((
            engine,
            cost_limit,
            Some(Arc::new(CatalogImagePriceEstimator { catalog })),
        )),
    );

    let (status_unknown_res, err_unknown_res) = send_xai(
        &lifecycle,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image-pro", "prompt": "a cat", "resolution": "4K"}),
    )
    .await;
    assert_eq!(status_unknown_res, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        err_unknown_res["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cost limits unavailable")
    );
    assert!(dispatch.calls().is_empty());

    let (status_unbounded, _) = send_xai(
        &lifecycle,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image-unbounded", "prompt": "a cat"}),
    )
    .await;
    assert_eq!(status_unbounded, StatusCode::SERVICE_UNAVAILABLE);
    assert!(dispatch.calls().is_empty());

    let (status_auto, _) = send_xai(
        &lifecycle,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image-pro", "prompt": "a cat", "quality": "auto", "resolution": "1K"}),
    )
    .await;
    assert_eq!(status_auto, StatusCode::TOO_MANY_REQUESTS);
    assert!(dispatch.calls().is_empty());

    let (status_high_2k, _) = send_xai(
        &lifecycle,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image-pro", "prompt": "a cat", "quality": "high", "resolution": "2K"}),
    )
    .await;
    assert_eq!(status_high_2k, StatusCode::TOO_MANY_REQUESTS);
    assert!(dispatch.calls().is_empty());

    let (status_ok, _) = send_xai(
        &lifecycle,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image-pro", "prompt": "a cat", "quality": "MEDIUM", "resolution": "1K"}),
    )
    .await;
    assert_eq!(status_ok, StatusCode::OK);
    assert_eq!(dispatch.calls().len(), 1);
}

#[tokio::test]
async fn xai_large_benign_conversation_routes_normally_on_oauth_and_multikey_pools() {
    let ok_response = Bytes::from_static(
        br#"{"id":"resp_large","model":"grok-4.7","status":"completed","usage":{"input_tokens":10,"output_tokens":5}}"#,
    );
    let large_17k_input: Vec<serde_json::Value> = (0..17_000)
        .map(|i| json!({"role": "user", "content": format!("turn-{i}")}))
        .collect();
    // 45,000 structured items yield >135,000 container nodes (> MAX_INSPECT_NODES = 131_072),
    // exercising the HTTP raw-byte fallback proof.
    let large_structured_input: Vec<serde_json::Value> = (0..45_000)
        .map(|i| json!({"role": "user", "content": [{"type": "input_text", "text": i}]}))
        .collect();

    // 1. OAuth-only pool (cli-chat-proxy.grok.com)
    let (lifecycle_oauth, dispatch_oauth) = build_lifecycle(
        vec![
            ScriptedUpstream::new(1, "xai-cli", UpstreamKind::XaiOauth, None).with_replies(vec![
                (StatusCode::OK, "application/json", ok_response.clone()),
                (StatusCode::OK, "application/json", ok_response.clone()),
            ]),
        ],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        None,
    );
    let (status_17k_oauth, _) = send_xai(
        &lifecycle_oauth,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "input": large_17k_input}),
    )
    .await;
    assert_eq!(status_17k_oauth, StatusCode::OK);

    let (status_135k_oauth, _) = send_xai(
        &lifecycle_oauth,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "input": large_structured_input}),
    )
    .await;
    assert_eq!(status_135k_oauth, StatusCode::OK);
    assert_eq!(dispatch_oauth.calls().len(), 2);

    // 2. Multi-xai_api_key pool (api.x.ai): benign >131k passes; escaped `fil\u0065_id` fails closed 409.
    let (lifecycle_multikey, dispatch_multikey) = build_lifecycle(
        vec![
            ScriptedUpstream::new(
                1,
                "xai-a",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            )
            .with_replies(vec![
                (StatusCode::OK, "application/json", ok_response.clone()),
                (StatusCode::OK, "application/json", ok_response),
            ]),
            ScriptedUpstream::new(
                2,
                "xai-b",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            ),
        ],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        None,
    );
    let (status_17k_multi, _) = send_xai(
        &lifecycle_multikey,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "input": large_17k_input}),
    )
    .await;
    assert_eq!(status_17k_multi, StatusCode::OK);

    let (status_135k_multi, _) = send_xai(
        &lifecycle_multikey,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "input": large_structured_input}),
    )
    .await;
    assert_eq!(status_135k_multi, StatusCode::OK);
    assert_eq!(dispatch_multikey.calls().len(), 2);

    // Raw HTTP body with unicode-escaped `"fil\u0065_id"` past the 131k node budget must fail closed (409).
    let mut escaped_items = large_structured_input;
    escaped_items.push(json!("__ESCAPE_MARKER__"));
    let escaped_raw = serde_json::to_string(&json!({
        "model": "grok-4.7",
        "input": escaped_items,
    }))
    .unwrap()
    .replace(
        r#""__ESCAPE_MARKER__""#,
        r#"{"type":"input_file","fil\u0065_id":"file_esc"}"#,
    )
    .into_bytes();
    let (status_escaped, escaped_json) = send_xai_raw(
        &lifecycle_multikey,
        "POST",
        "/v1/responses",
        Bytes::from(escaped_raw),
    )
    .await;
    assert_eq!(status_escaped, StatusCode::CONFLICT);
    assert_eq!(
        escaped_json["error"]["code"],
        "upstream_affinity_unavailable"
    );
    assert_eq!(dispatch_multikey.calls().len(), 2);
}

#[tokio::test]
async fn xai_image_generation_without_usage_retains_admitted_cost_usd_reservation() {
    let bus = TestLifecycleBus::new();
    let pricing = cc_lb_pricing::spawn_lifecycle_pricing_subscriber(
        bus.bus.attach_lifecycle_pricing(64),
        bus.bus.clone(),
    );
    let engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(cc_lb_clock::SystemClock),
    );
    let reconcile = cc_lb_event_pipeline::spawn_lifecycle_limit_reconcile_subscriber(
        bus.bus.attach_lifecycle_limit_reconcile(64),
        engine.clone(),
    );
    let mut events = bus.bus.subscribe_lifecycle();

    let img_no_usage = Bytes::from_static(br#"{"data":[{"url":"https://img.x.ai/no-usage.png"}]}"#);
    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(
                1,
                "xai-api",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            )
            .with_replies(vec![
                (StatusCode::OK, "application/json", img_no_usage.clone()),
                (StatusCode::OK, "application/json", img_no_usage),
            ]),
        ],
        None,
        Some(&bus),
        Some((
            engine,
            vec![Limit {
                kind: LimitKind::CostUsd,
                window_secs: 60,
                cap_micros: 40_000,
            }],
            Some(Arc::new(FixedImagePriceEstimator {
                unit_price_micros: Some(20_000),
            })),
        )),
    );

    for _ in 0..2 {
        let (status, _) = send_xai(
            &lifecycle,
            "POST",
            "/v1/images/generations",
            json!({"model": "grok-imagine-image", "prompt": "a cat", "n": 1}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
    assert_eq!(dispatch.calls().len(), 2);

    // Deterministically drain both Priced events (with total_micros == None) and flush
    // pricing -> limit reconciliation via subscriber shutdown before sending the 3rd request.
    let mut priced_events = 0_usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while priced_events < 2 {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, events.recv()).await {
            Ok(Ok(LifecycleEvent::Priced { cost, .. })) => {
                assert_eq!(cost.total_micros, None);
                priced_events += 1;
            }
            Ok(Ok(_)) => continue,
            other => panic!("expected 2 Priced events for usage-less images, got {other:?}"),
        }
    }
    pricing.shutdown().await;
    reconcile.shutdown().await;

    let (status_third, _) = send_xai(
        &lifecycle,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image", "prompt": "a cat", "n": 1}),
    )
    .await;
    assert_eq!(
        status_third,
        StatusCode::TOO_MANY_REQUESTS,
        "3rd usage-less image request must hit 429 because admitted 40_000 budget was retained"
    );
    assert_eq!(dispatch.calls().len(), 2);
}

#[tokio::test]
async fn xai_server_side_tools_fail_closed_under_cost_usd_and_allow_non_cost_or_function_tools() {
    let ok_response = Bytes::from_static(
        br#"{"id":"resp_ok","model":"grok-4.7","status":"completed","usage":{"input_tokens":10,"output_tokens":5}}"#,
    );

    // 1. Principal with CostUsd limit: server-side tools reject pre-dispatch with 503 CostUnavailable,
    //    while client-side function tools still estimate token cost and dispatch normally.
    let cost_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(cc_lb_clock::SystemClock),
    );
    let (lc_cost, dispatch_cost) = build_lifecycle(
        vec![
            ScriptedUpstream::new(
                1,
                "xai-api",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            )
            .with_replies(vec![
                (StatusCode::OK, "application/json", ok_response.clone()),
                (StatusCode::OK, "application/json", ok_response.clone()),
            ]),
        ],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        Some((
            cost_engine,
            vec![Limit {
                kind: LimitKind::CostUsd,
                window_secs: 60,
                cap_micros: 100_000,
            }],
            Some(Arc::new(FixedImagePriceEstimator {
                unit_price_micros: Some(20_000),
            })),
        )),
    );

    for (path, body) in [
        (
            "/v1/responses",
            json!({"model": "grok-4.7", "tools": [{"type": "web_search"}], "input": "news"}),
        ),
        (
            "/v1/responses",
            json!({"model": "grok-4.7", "tools": [{"type": "collections_search", "collection_ids": ["c1"]}], "input": "docs"}),
        ),
        (
            "/v1/chat/completions",
            json!({"model": "grok-4.7", "search_parameters": {"mode": "auto"}, "messages": [{"role": "user", "content": "hi"}]}),
        ),
    ] {
        let (status, err) = send_xai(&lc_cost, "POST", path, body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "path={path}");
        assert!(
            err["error"]["message"]
                .as_str()
                .unwrap()
                .contains("cost limits unavailable"),
            "unexpected error for {path}: {err}"
        );
    }
    assert!(dispatch_cost.calls().is_empty());

    let (fn_status, fn_body) = send_xai(
        &lc_cost,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "tools": [{"type": "function", "name": "local_fn"}], "input": "hi"}),
    )
    .await;
    assert_eq!(fn_status, StatusCode::OK, "fn_body={fn_body}");
    let (off_search_status, off_body) = send_xai(
        &lc_cost,
        "POST",
        "/v1/chat/completions",
        json!({"model": "grok-4.7", "search_parameters": {"mode": "off"}, "messages": [{"role": "user", "content": "hi"}]}),
    )
    .await;
    assert_eq!(off_search_status, StatusCode::OK, "off_body={off_body}");
    assert_eq!(dispatch_cost.calls().len(), 2);

    // 2. Principal without CostUsd limits (Requests limit only): server-side tools dispatch normally.
    let req_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(cc_lb_clock::SystemClock),
    );
    let (lc_req, dispatch_req) = build_lifecycle(
        vec![
            ScriptedUpstream::new(
                1,
                "xai-api",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            )
            .with_replies(vec![(StatusCode::OK, "application/json", ok_response)]),
        ],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        Some((
            req_engine,
            vec![Limit {
                kind: LimitKind::Requests,
                window_secs: 60,
                cap_micros: 10,
            }],
            Some(Arc::new(FixedImagePriceEstimator {
                unit_price_micros: Some(20_000),
            })),
        )),
    );
    let (req_status, _) = send_xai(
        &lc_req,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "tools": [{"type": "web_search"}], "input": "news"}),
    )
    .await;
    assert_eq!(req_status, StatusCode::OK);
    assert_eq!(dispatch_req.calls().len(), 1);
}
