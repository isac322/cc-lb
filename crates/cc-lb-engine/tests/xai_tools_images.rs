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
            let reply_host = if guard.get(&host).is_some_and(|q| !q.is_empty()) {
                Some(host.as_str())
            } else if host == "api.x.ai"
                && guard
                    .get("cli-chat-proxy.grok.com")
                    .is_some_and(|q| !q.is_empty())
            {
                Some("cli-chat-proxy.grok.com")
            } else {
                None
            };
            if let Some(queue) = reply_host.and_then(|key| guard.get_mut(key)) {
                queue.remove(0)
            } else {
                (
                    StatusCode::OK,
                    "application/json",
                    Bytes::from_static(br#"{"id":"resp_ok","status":"completed"}"#),
                )
            }
        };
        let mut response = Response::new(Body::from(body));
        *response.status_mut() = status;
        if !content_type.is_empty() {
            response.headers_mut().insert(
                http::header::CONTENT_TYPE,
                HeaderValue::from_static(content_type),
            );
        }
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
async fn xai_media_file_references_require_one_eligible_upstream() {
    let cli = ScriptedUpstream::new(1, "xai-cli", UpstreamKind::XaiOauth, None);
    let owner = ScriptedUpstream::new(2, "xai-owner", UpstreamKind::XaiApiKey, None);
    let other = ScriptedUpstream::new(
        3,
        "xai-other",
        UpstreamKind::XaiApiKey,
        Some("https://us-east-1.api.x.ai/"),
    );
    let (ambiguous, ambiguous_dispatch) =
        build_lifecycle(vec![cli.clone(), owner.clone(), other], None, None, None);
    let (pinned, pinned_dispatch) = build_lifecycle(vec![cli.clone(), owner], None, None, None);
    let (unavailable, unavailable_dispatch) = build_lifecycle(vec![cli], None, None, None);

    let mut expected = Vec::new();
    for (path, model, fields) in [
        (
            "/v1/images/edits",
            "grok-imagine-image",
            json!({"image": {"file_id": "file_image"}}),
        ),
        (
            "/v1/images/edits",
            "grok-imagine-image",
            json!({"images": [{"url": "https://example.com/image.png"}, {"file_id": "file_image"}]}),
        ),
        (
            "/v1/videos/generations",
            "grok-imagine-video-1.5",
            json!({"image": {"file_id": "file_first_frame"}}),
        ),
        (
            "/v1/videos/generations",
            "grok-imagine-video-1.5",
            json!({"reference_images": [{"file_id": "file_reference"}]}),
        ),
        (
            "/v1/videos/generations",
            "grok-imagine-video-1.5",
            json!({"last_frame": {"file_id": "file_last_frame"}}),
        ),
        (
            "/v1/videos/generations",
            "grok-imagine-video-1.5",
            json!({"keyframes": [{"timestamp_s": 2, "image": {"file_id": "file_mid_frame"}}]}),
        ),
    ] {
        let mut body = fields;
        body["model"] = json!(model);
        body["prompt"] = json!("A paper boat");
        for (lifecycle, expected_status) in [
            (&ambiguous, StatusCode::CONFLICT),
            (&pinned, StatusCode::OK),
            (&unavailable, StatusCode::SERVICE_UNAVAILABLE),
        ] {
            let (status, result) = send_xai(lifecycle, "POST", path, body.clone()).await;
            assert_eq!(status, expected_status, "{path}: {body}: {result}");
        }
        expected.push((
            "api.x.ai".to_owned(),
            path.to_owned(),
            Bytes::from(body.to_string()),
        ));
    }
    assert!(ambiguous_dispatch.calls().is_empty());
    assert!(unavailable_dispatch.calls().is_empty());
    assert_eq!(pinned_dispatch.calls(), expected);

    for (path, body) in [
        (
            "/v1/images/edits",
            json!({"model": "grok-imagine-image", "prompt": "A paper boat", "image": {"url": "https://example.com/image.png"}}),
        ),
        (
            "/v1/videos/generations",
            json!({"model": "grok-imagine-video-1.5", "prompt": "A paper boat", "image": {"url": "https://example.com/image.png"}}),
        ),
    ] {
        let (status, result) = send_xai(&unavailable, "POST", path, body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {result}");
    }
    let url_input_calls = unavailable_dispatch.calls();
    assert_eq!(url_input_calls.len(), 2);
    assert!(
        url_input_calls
            .iter()
            .all(|(host, _, _)| host == "cli-chat-proxy.grok.com")
    );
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
async fn xai_store_true_routes_default_oauth_to_api_host_and_allows_failover() {
    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(1, "xai-cli", UpstreamKind::XaiOauth, None),
            ScriptedUpstream::new(
                2,
                "xai-api-1",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            )
            .with_replies(vec![
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    "application/json",
                    Bytes::from_static(br#"{"error":"rate_limited"}"#),
                ),
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    "application/json",
                    Bytes::from_static(br#"{"error":"rate_limited"}"#),
                ),
            ]),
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
    assert_eq!(hosts, vec!["api.x.ai", "api.x.ai", "us-east-1.api.x.ai"]);

    // Default XaiOauth-only pool resolves store: true to api.x.ai and succeeds.
    let (lifecycle_oauth_only, dispatch_oauth_only) = build_lifecycle(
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
    let (status, _) = send_xai(
        &lifecycle_oauth_only,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "store": true, "input": "hello"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dispatch_oauth_only.calls().len(), 1);
    assert_eq!(dispatch_oauth_only.calls()[0].0, "api.x.ai");

    // XaiApiKey explicitly pointed at cli-chat-proxy.grok.com remains rejected for store: true.
    let (lifecycle_cli_key, dispatch_cli_key) = build_lifecycle(
        vec![ScriptedUpstream::new(
            1,
            "xai-key-cli",
            UpstreamKind::XaiApiKey,
            Some("https://cli-chat-proxy.grok.com/"),
        )],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        None,
    );
    let (status, err) = send_xai(
        &lifecycle_cli_key,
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
    assert!(dispatch_cli_key.calls().is_empty());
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
            ScriptedUpstream::new(1, "xai-cli", UpstreamKind::XaiOauth, None).with_replies(vec![
                (
                    StatusCode::OK,
                    "application/json",
                    Bytes::from_static(
                        br#"{"data":[{"url":"https://img.x.ai/1.png"}],"usage":{"cost_in_usd_ticks":200000000}}"#,
                    ),
                ),
            ]),
            ScriptedUpstream::new(2, "xai-api", UpstreamKind::XaiApiKey, Some("https://api.x.ai/"))
                .with_replies(vec![(
                    StatusCode::OK,
                    "application/json",
                    Bytes::from_static(br#"{"models":[{"id":"grok-imagine-image"}]}"#),
                )]),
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

    // 2. Sync image generation routes default XaiOauth to cli-chat-proxy.grok.com.
    let (status, _) = send_xai(
        &lifecycle,
        "POST",
        "/v1/images/generations",
        json!({"model": "grok-imagine-image", "prompt": "a fox"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dispatch.calls().len(), 1);
    assert_eq!(dispatch.calls()[0].0, "cli-chat-proxy.grok.com");
    assert_eq!(dispatch.calls()[0].1, "/v1/images/generations");

    // 3. Image generation models route default XaiOauth to api.x.ai.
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

    // 4. Unsupported image variation/get stay 404 operation_not_supported.
    for (method, path) in [
        ("POST", "/v1/images/variations"),
        ("GET", "/v1/images/img_1"),
    ] {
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

#[tokio::test]
async fn xai_default_oauth_routes_operations_to_correct_host_and_preserves_custom_urls() {
    let store = Arc::new(InMemoryAffinityStore::default());
    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(1, "xai-oauth-default", UpstreamKind::XaiOauth, None)
                .with_replies(vec![
                    (
                        StatusCode::OK,
                        "application/json",
                        Bytes::from_static(br#"{"id":"resp_cli","status":"completed"}"#),
                    ),
                    (
                        StatusCode::OK,
                        "application/json",
                        Bytes::from_static(br#"{"id":"chat_cli"}"#),
                    ),
                    (
                        StatusCode::OK,
                        "application/json",
                        Bytes::from_static(br#"{"data":[]}"#),
                    ),
                    (
                        StatusCode::OK,
                        "application/json",
                        Bytes::from_static(br#"{"data":[{"url":"https://img.x.ai/gen.png"}]}"#),
                    ),
                    (
                        StatusCode::OK,
                        "application/json",
                        Bytes::from_static(br#"{"data":[{"url":"https://img.x.ai/edit.png"}]}"#),
                    ),
                    (
                        StatusCode::OK,
                        "application/json",
                        Bytes::from_static(br#"{"request_id":"vid_oauth_1"}"#),
                    ),
                    (
                        StatusCode::OK,
                        "application/json",
                        Bytes::from_static(br#"{"status":"pending"}"#),
                    ),
                ]),
        ],
        Some(store.clone()),
        None,
        None,
    );

    // Seed resp_owned -> upstream 1 so previous_response_id resolves.
    store
        .bind_upstream_affinities(
            &[UpstreamAffinityBinding {
                key: UpstreamAffinityKey {
                    principal_id: PRINCIPAL.to_owned(),
                    provider: "xai".to_owned(),
                    kind: UpstreamAffinityKind::OpenaiResponseId,
                    value_sha256: Sha256::digest(b"resp_owned").into(),
                },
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

    let default_host_cases = [
        (
            "POST",
            "/v1/responses",
            json!({"model": "grok-4.7", "input": "hi"}),
        ),
        (
            "POST",
            "/v1/chat/completions",
            json!({"model": "grok-4.7", "messages": [{"role": "user", "content": "hi"}]}),
        ),
        ("GET", "/v1/models", Value::Null),
        (
            "POST",
            "/v1/images/generations",
            json!({"model": "grok-imagine-image", "prompt": "a cat"}),
        ),
        (
            "POST",
            "/v1/images/edits",
            json!({"model": "grok-imagine-image", "prompt": "make blue", "image": {"url": "https://img.x.ai/a.png"}}),
        ),
        (
            "POST",
            "/v1/videos/generations",
            json!({"model": "grok-imagine-video", "prompt": "a cat running"}),
        ),
        ("GET", "/v1/videos/vid_oauth_1", Value::Null),
    ];
    for (method, path, body) in default_host_cases {
        let (status, _) = send_xai(&lifecycle, method, path, body).await;
        assert_eq!(status, StatusCode::OK, "Default host {method} {path}");
    }

    let api_host_cases = [
        (
            "POST",
            "/v1/responses",
            json!({"model": "grok-4.7", "store": true, "input": "hi"}),
        ),
        (
            "POST",
            "/v1/responses",
            json!({"model": "grok-4.7", "previous_response_id": "resp_owned", "input": "next"}),
        ),
        (
            "POST",
            "/v1/responses/compact",
            json!({"model": "grok-4.7", "input": []}),
        ),
        (
            "POST",
            "/v1/tts",
            json!({"text": "hello world", "voice_id": "eve"}),
        ),
        ("GET", "/v1/image-generation-models", Value::Null),
    ];
    for (method, path, body) in api_host_cases {
        let (status, _) = send_xai(&lifecycle, method, path, body).await;
        assert_eq!(status, StatusCode::OK, "ApiHost {method} {path}");
    }

    let calls = dispatch.calls();
    let hosts: Vec<(&str, &str)> = calls
        .iter()
        .map(|(h, p, _)| (h.as_str(), p.as_str()))
        .collect();
    assert_eq!(
        hosts,
        vec![
            ("cli-chat-proxy.grok.com", "/v1/responses"),
            ("cli-chat-proxy.grok.com", "/v1/chat/completions"),
            ("cli-chat-proxy.grok.com", "/v1/models"),
            ("cli-chat-proxy.grok.com", "/v1/images/generations"),
            ("cli-chat-proxy.grok.com", "/v1/images/edits"),
            ("cli-chat-proxy.grok.com", "/v1/videos/generations"),
            ("cli-chat-proxy.grok.com", "/v1/videos/vid_oauth_1"),
            ("api.x.ai", "/v1/responses"),
            ("api.x.ai", "/v1/responses"),
            ("api.x.ai", "/v1/responses/compact"),
            ("api.x.ai", "/v1/tts"),
            ("api.x.ai", "/v1/image-generation-models"),
        ]
    );

    // Custom non-cli-chat-proxy URL (e.g., 127.0.0.1 mock) is preserved across both Default and ApiHost.
    let (lc_mock, dispatch_mock) = build_lifecycle(
        vec![ScriptedUpstream::new(
            1,
            "xai-oauth-mock",
            UpstreamKind::XaiOauth,
            Some("http://127.0.0.1:18080/"),
        )],
        Some(Arc::new(InMemoryAffinityStore::default())),
        None,
        None,
    );
    let (s1, _) = send_xai(
        &lc_mock,
        "POST",
        "/v1/responses",
        json!({"model": "grok-4.7", "input": "hi"}),
    )
    .await;
    let (s2, _) = send_xai(
        &lc_mock,
        "POST",
        "/v1/tts",
        json!({"text": "hi", "voice_id": "eve"}),
    )
    .await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(
        dispatch_mock
            .calls()
            .iter()
            .map(|c| c.0.as_str())
            .collect::<Vec<_>>(),
        vec!["127.0.0.1", "127.0.0.1"]
    );
}

#[tokio::test]
async fn xai_multipart_image_edits_enforces_deferred_400_and_cost_usd_admission() {
    let cost_limit = vec![Limit {
        kind: LimitKind::CostUsd,
        window_secs: 60,
        cap_micros: 50_000,
    }];
    let engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(cc_lb_clock::SystemClock),
    );
    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(1, "xai-cli", UpstreamKind::XaiOauth, None).with_replies(vec![(
                StatusCode::OK,
                "application/json",
                Bytes::from_static(br#"{"data":[{"url":"https://img.x.ai/edited.png"}]}"#),
            )]),
        ],
        None,
        None,
        Some((
            engine,
            cost_limit,
            Some(Arc::new(FixedImagePriceEstimator {
                unit_price_micros: Some(20_000),
            })),
        )),
    );

    let send_multipart = |fields: &[(&str, Option<&str>, &str)]| {
        let boundary = "xai-test-boundary";
        let mut body = Vec::new();
        for (name, filename, value) in fields {
            body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            if let Some(fname) = filename {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{fname}\"\r\nContent-Type: image/png\r\n\r\n"
                    )
                    .as_bytes(),
                );
            } else {
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                );
            }
            body.extend_from_slice(value.as_bytes());
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());

        let mut req = Request::builder()
            .method("POST")
            .uri("/v1/images/edits")
            .header("x-api-key", managed_api_key())
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Bytes::from(body))
            .unwrap();
        req.extensions_mut().insert(ProviderScope(Provider::Xai));
        let lc = &lifecycle;
        async move {
            let auth = lc.authenticate(req.headers()).await.unwrap();
            let resp = lc.handle(req, &auth).await.unwrap();
            let status = resp.status();
            let (_, _, raw) = collect_body(resp).await;
            let parsed: Value = serde_json::from_slice(&raw)
                .unwrap_or_else(|_| json!({"raw": String::from_utf8_lossy(&raw).into_owned()}));
            (status, parsed)
        }
    };

    // 1. Multipart deferred=true must be rejected pre-dispatch with 400.
    let (status_def, err_def) = send_multipart(&[
        ("image", Some("in.png"), "PNGDATA"),
        ("model", None, "grok-imagine-image"),
        ("prompt", None, "edit"),
        ("deferred", None, "true"),
    ])
    .await;
    assert_eq!(status_def, StatusCode::BAD_REQUEST);
    assert_eq!(err_def["error"]["type"], "invalid_request_error");
    assert!(dispatch.calls().is_empty());

    // 2. Multipart n=3 (3 * 20_000 = 60_000 > 50_000 cap) must reject with 429 pre-dispatch.
    let (status_over, _) = send_multipart(&[
        ("image", Some("in.png"), "PNGDATA"),
        ("model", None, "grok-imagine-image"),
        ("prompt", None, "edit"),
        ("n", None, "3"),
        ("quality", None, "high"),
        ("resolution", None, "1k"),
        ("size", None, "1024x1024"),
    ])
    .await;
    assert_eq!(status_over, StatusCode::TOO_MANY_REQUESTS);
    assert!(dispatch.calls().is_empty());

    // 3. Multipart n=2 (40_000 <= 50_000 cap) passes admission and preserves raw multipart body.
    let (status_ok, _) = send_multipart(&[
        ("image", Some("in.png"), "PNGDATA"),
        ("model", None, "grok-imagine-image"),
        ("prompt", None, "edit"),
        ("n", None, "2"),
    ])
    .await;
    assert_eq!(status_ok, StatusCode::OK);
    assert_eq!(dispatch.calls().len(), 1);
    assert_eq!(dispatch.calls()[0].0, "cli-chat-proxy.grok.com");
    assert_eq!(dispatch.calls()[0].1, "/v1/images/edits");
    assert!(
        String::from_utf8_lossy(&dispatch.calls()[0].2).contains("PNGDATA"),
        "multipart binary image field must pass through intact"
    );

    // 4. Malformed, duplicated, filename-spoofed, or oversized multipart control fields fail closed (400).
    let oversized_n = "9".repeat(5_000);
    for (label, fields) in [
        (
            "deferred with filename",
            vec![
                ("image", Some("in.png"), "PNGDATA"),
                ("deferred", Some("deferred.txt"), "true"),
            ],
        ),
        (
            "duplicate deferred",
            vec![
                ("image", Some("in.png"), "PNGDATA"),
                ("deferred", None, "true"),
                ("deferred", None, "false"),
            ],
        ),
        (
            "oversized n",
            vec![
                ("image", Some("in.png"), "PNGDATA"),
                ("n", None, oversized_n.as_str()),
            ],
        ),
        (
            "non-numeric n",
            vec![("image", Some("in.png"), "PNGDATA"), ("n", None, "abc")],
        ),
        (
            "invalid deferred syntax",
            vec![
                ("image", Some("in.png"), "PNGDATA"),
                ("deferred", None, "maybe"),
            ],
        ),
    ] {
        let (bad_status, bad_err) = send_multipart(&fields).await;
        assert_eq!(bad_status, StatusCode::BAD_REQUEST, "{label}");
        assert_eq!(bad_err["error"]["type"], "invalid_request_error", "{label}");
    }

    let mut bad_boundary_req = Request::builder()
        .method("POST")
        .uri("/v1/images/edits")
        .header("x-api-key", managed_api_key())
        .header("content-type", "multipart/form-data")
        .body(Bytes::from_static(b"--broken\r\n"))
        .unwrap();
    bad_boundary_req
        .extensions_mut()
        .insert(ProviderScope(Provider::Xai));
    let auth = lifecycle
        .authenticate(bad_boundary_req.headers())
        .await
        .unwrap();
    let bad_resp = lifecycle.handle(bad_boundary_req, &auth).await.unwrap();
    assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        dispatch.calls().len(),
        1,
        "rejected multipart edits must never dispatch"
    );
}

#[tokio::test]
async fn xai_video_affinity_fail_closed_and_cost_usd_behaviors() {
    let store = Arc::new(InMemoryAffinityStore::default());
    let bus = TestLifecycleBus::new();
    let _pricing = cc_lb_pricing::spawn_lifecycle_pricing_subscriber(
        bus.bus.attach_lifecycle_pricing(64),
        bus.bus.clone(),
    );
    let mut events = bus.bus.subscribe_lifecycle();

    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(1, "xai-a", UpstreamKind::XaiOauth, None).with_replies(vec![
                (
                    StatusCode::OK,
                    "application/json",
                    Bytes::from_static(br#"{"request_id":"vid_owned_a"}"#),
                ),
                (
                    StatusCode::OK,
                    "application/json",
                    Bytes::from_static(
                        br#"{"status":"done","video":{"url":"https://vid.x.ai/a.mp4"},"usage":{"cost_in_usd_ticks":500000000}}"#,
                    ),
                ),
                (
                    StatusCode::OK,
                    "application/json",
                    Bytes::from_static(
                        br#"{"status":"done","video":{"url":"https://vid.x.ai/a.mp4"},"usage":{"cost_in_usd_ticks":500000000}}"#,
                    ),
                ),
            ]),
            ScriptedUpstream::new(
                2,
                "xai-b",
                UpstreamKind::XaiApiKey,
                Some("https://api.x.ai/"),
            ),
        ],
        Some(store.clone()),
        Some(&bus),
        None,
    );

    // 1. Unestablished video ID fails closed with 404 without guessing across multi-upstream pool.
    let (status_missing, err_missing) =
        send_xai(&lifecycle, "GET", "/v1/videos/vid_unknown", Value::Null).await;
    assert_eq!(status_missing, StatusCode::NOT_FOUND);
    assert_eq!(err_missing["error"]["code"], "video_not_found");
    assert!(dispatch.calls().is_empty());

    // 2. Create video on xai-a (cli-chat-proxy.grok.com) -> binds XaiVideoRequest affinity.
    let (status_create, create_body) = send_xai(
        &lifecycle,
        "POST",
        "/v1/videos/generations",
        json!({"model": "grok-imagine-video", "prompt": "waves"}),
    )
    .await;
    assert_eq!(status_create, StatusCode::OK);
    assert_eq!(create_body["request_id"], "vid_owned_a");
    assert_eq!(dispatch.calls().len(), 1);
    assert_eq!(dispatch.calls()[0].0, "cli-chat-proxy.grok.com");

    // 3. Repeated polls pin strictly to xai-a and do NOT bill/price repeated cost_in_usd_ticks.
    for _ in 0..2 {
        let (status_poll, poll_body) =
            send_xai(&lifecycle, "GET", "/v1/videos/vid_owned_a", Value::Null).await;
        assert_eq!(status_poll, StatusCode::OK);
        assert_eq!(poll_body["status"], "done");
    }
    assert_eq!(dispatch.calls().len(), 3);
    assert_eq!(dispatch.calls()[1].0, "cli-chat-proxy.grok.com");
    assert_eq!(dispatch.calls()[2].0, "cli-chat-proxy.grok.com");

    // Wait for all 3 dispatched requests (1 create + 2 polls) to terminate, plus
    // a brief drain check that UsageShape::None emitted ZERO UsageObserved or Priced events.
    let mut terminated_count = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        let wait = if terminated_count >= 4 {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(200)
        };
        match tokio::time::timeout(wait, events.recv()).await {
            Ok(Ok(LifecycleEvent::UsageObserved { .. })) => {
                panic!("video create/poll must never extract usage.cost_in_usd_ticks");
            }
            Ok(Ok(LifecycleEvent::Priced { cost, .. })) if cost.total_micros.is_some() => {
                panic!("video create/poll must never emit priced total cost");
            }
            Ok(Ok(LifecycleEvent::RequestTerminated { .. })) => {
                terminated_count += 1;
            }
            Ok(Ok(_)) => continue,
            _ if terminated_count >= 4 => break,
            _ => break,
        }
    }
    assert_eq!(
        terminated_count, 4,
        "expected 404 + create + 2 polls to terminate"
    );

    // 4. Under CostUsd limits: POST /v1/videos/generations fails closed 503 CostUnavailable,
    //    while GET /v1/videos/{id} poll is allowed without a model field.
    let cost_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(cc_lb_clock::SystemClock),
    );
    let (lc_cost, dispatch_cost) = build_lifecycle(
        vec![ScriptedUpstream::new(
            1,
            "xai-a",
            UpstreamKind::XaiOauth,
            None,
        )],
        Some(store),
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
    let (status_create_cost, err_create_cost) = send_xai(
        &lc_cost,
        "POST",
        "/v1/videos/generations",
        json!({"model": "grok-imagine-video", "prompt": "waves"}),
    )
    .await;
    assert_eq!(status_create_cost, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        err_create_cost["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cost limits unavailable")
    );
    assert!(dispatch_cost.calls().is_empty());

    let (status_poll_cost, _) =
        send_xai(&lc_cost, "GET", "/v1/videos/vid_owned_a", Value::Null).await;
    assert_eq!(status_poll_cost, StatusCode::OK);
    assert_eq!(dispatch_cost.calls().len(), 1);
}

#[tokio::test]
async fn xai_tts_streams_binary_without_content_type_and_fails_closed_under_cost_usd() {
    let mp3_bytes = Bytes::from_static(b"ID3\x03\x00\x00\x00raw-mp3-without-newlines-or-sse");
    let (lifecycle, dispatch) = build_lifecycle(
        vec![
            ScriptedUpstream::new(1, "xai-oauth", UpstreamKind::XaiOauth, None)
                .with_replies(vec![(StatusCode::OK, "", mp3_bytes.clone())]),
        ],
        None,
        None,
        None,
    );
    let mut req = Request::builder()
        .method("POST")
        .uri("/v1/tts")
        .header("x-api-key", managed_api_key())
        .body(Bytes::from(
            serde_json::to_vec(&json!({"text": "hello", "voice_id": "eve"})).unwrap(),
        ))
        .unwrap();
    req.extensions_mut().insert(ProviderScope(Provider::Xai));
    let auth = lifecycle.authenticate(req.headers()).await.unwrap();
    let resp = lifecycle.handle(req, &auth).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let (_, _, raw) = collect_body(resp).await;
    assert_eq!(raw, mp3_bytes);
    assert_eq!(dispatch.calls().len(), 1);
    assert_eq!(dispatch.calls()[0].0, "api.x.ai");
    assert_eq!(dispatch.calls()[0].1, "/v1/tts");

    // Under CostUsd limits: POST /v1/tts fails closed with 503 CostUnavailable even without model.
    let cost_engine = LimitEngine::new(
        Arc::new(KeyConcurrencyManager::new()),
        Arc::new(cc_lb_clock::SystemClock),
    );
    let (lc_cost, dispatch_cost) = build_lifecycle(
        vec![ScriptedUpstream::new(
            1,
            "xai-oauth",
            UpstreamKind::XaiOauth,
            None,
        )],
        None,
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
    let (status_cost, err_cost) = send_xai(
        &lc_cost,
        "POST",
        "/v1/tts",
        json!({"text": "hello", "voice_id": "eve"}),
    )
    .await;
    assert_eq!(status_cost, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        err_cost["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cost limits unavailable")
    );
    assert!(dispatch_cost.calls().is_empty());
}
