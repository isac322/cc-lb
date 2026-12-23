//! A cost limit reserves one Google Search for a request that may search.

use crate::common;

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_control::api_keys::concurrent_guard::KeyConcurrencyManager;
use cc_lb_control::api_keys::limit_engine::LimitEngine;
use cc_lb_control::api_keys::principal_view::PrincipalView;
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder};
use cc_lb_engine::{Lifecycle, LifecycleConfig, LimitCostEstimator, ProviderScope};
use cc_lb_pricing::{
    CatalogSnapshot, CatalogStatus, LocalCacheInputEstimate, PriceCatalog, Pricing, PricingContext,
    UsdPerMillion,
};
use cc_lb_storage_api::principal::{Limit, LimitKind};
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_storage_api::{KeyStatus, StoredApiKeyRecord};
use cc_lb_upstream::{ApiKeyAwareSignerFactory, Signer, SignerError, SignerFactory};
use common::{DispatchMode, MockDispatch, TestAuthn, TestState, collect_body, messages_request};
use http::StatusCode;
use http::header::CONTENT_TYPE;
use serde_json::{Value, json};

struct CatalogEstimator(Arc<PriceCatalog>);

impl LimitCostEstimator for CatalogEstimator {
    fn estimate_max(&self, _: &str, _: u64, _: u64, _: Option<&str>) -> Option<i64> {
        None
    }

    fn estimate_max_with_local_cache(
        &self,
        _: &str,
        _: LocalCacheInputEstimate,
        _: u64,
        _: Option<&str>,
    ) -> Option<i64> {
        None
    }

    fn estimate_max_with_cache_and_images_for_context(
        &self,
        model: &str,
        max_input: u64,
        max_output: u64,
        cache_tokens: u64,
        can_cross_cache_cliff: bool,
        use_image_rates: bool,
        tier: Option<&str>,
        context: PricingContext,
    ) -> Option<i64> {
        self.0
            .estimate_max_with_cache_and_images_for_context(
                model,
                max_input,
                max_output,
                cache_tokens,
                can_cross_cache_cliff,
                use_image_rates,
                tier,
                context,
            )
            .map(|cost| cost as i64)
    }

    fn with_vertex_regional_uplift(&self, _: &str, cost_micros: i64) -> i64 {
        cost_micros * 11 / 10
    }

    fn gemini_search_micros(&self, model: &str, context: PricingContext) -> i64 {
        self.0.gemini_search_micros(model, context)
    }
}

/// Signs for any Vertex location, as the shared test factory cannot.
#[derive(Clone)]
struct AnyLocation(Arc<dyn SignerFactory>);

impl ApiKeyAwareSignerFactory for AnyLocation {
    fn with_router_choice(&self, _: String) -> Arc<dyn SignerFactory> {
        Arc::new(self.clone())
    }
}

#[async_trait]
impl SignerFactory for AnyLocation {
    async fn build(
        &self,
        upstream: &cc_lb_domain::Upstream,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        self.0.build(upstream).await
    }

    async fn build_for_vertex_location(
        &self,
        upstream: &cc_lb_domain::Upstream,
        _: &str,
    ) -> Result<Arc<dyn Signer>, SignerError> {
        self.0.build(upstream).await
    }
}

/// $1 per million input tokens and, for `gemini-search-test`, $0.014 per search.
fn catalog() -> Arc<PriceCatalog> {
    let names = ["gemini/gemini-search-test", "gemini/gemini-plain-test"];
    let mut snapshot = CatalogSnapshot::empty_cost_disabled();
    snapshot.status = CatalogStatus::Ok;
    let mut rows = json!({});
    for name in names {
        rows[name] = json!({
            "litellm_provider": "gemini",
            "input_cost_per_token": 1e-6,
            "output_cost_per_token": 2e-6,
        });
        snapshot.models.insert(
            name.to_owned(),
            Pricing {
                native: None,
                model: name.to_owned(),
                input_per_million_usd: UsdPerMillion::from_whole_usd(1),
                output_per_million_usd: UsdPerMillion::from_whole_usd(2),
                input_image_per_million_usd: None,
                output_image_per_million_usd: None,
                image_price_micros_usd: None,
                by_tier: BTreeMap::new(),
            },
        );
    }
    rows[names[0]]["search_context_cost_per_query"] = json!({"search_context_size_medium": 0.014});
    snapshot.raw_json = serde_json::to_vec(&rows).unwrap();
    let catalog = PriceCatalog::new_empty();
    catalog.install_snapshot(snapshot);
    catalog
}

fn upstream(kind: UpstreamKind) -> UpstreamRecord {
    UpstreamRecord {
        id: uuid::Uuid::from_u128(1),
        name: "gemini-primary".to_owned(),
        kind,
        base_url: Some("http://upstream.local/".parse().unwrap()),
        enabled: true,
        revision: 1,
        ..UpstreamRecord::default()
    }
}

async fn send(model: &str, tools: Value, limit: Limit) -> StatusCode {
    send_to(upstream(UpstreamKind::GeminiApiKey), model, tools, limit).await
}

/// Sends one request with an empty window and returns its status.
async fn send_to(upstream: UpstreamRecord, model: &str, tools: Value, limit: Limit) -> StatusCode {
    let state = TestState::default();
    let principal_view = Arc::new(PrincipalView::for_tests(
        "principal-test",
        true,
        vec!["*".to_owned()],
        vec![limit],
        HashMap::new(),
    ));
    let authn = TestAuthn::with_principal_view(state.clone(), principal_view);
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(AnyLocation(
            authn.with_router_choice(String::new()),
        )))
        .principal_view(authn.principal_view.clone())
        .upstream_records(vec![upstream])
        .build();
    let lifecycle = common::with_static_limit_subject(
        Lifecycle::new_with_dynamic_view(
            authn.authn.clone(),
            Arc::new(DynamicViewHolder::new(view)),
            Arc::new(MockDispatch {
                state: state.clone(),
                mode: DispatchMode::HeadersOk(http::HeaderMap::new()),
            }),
            LifecycleConfig::default(),
            Arc::new(cc_lb_clock::SystemClock),
        ),
        LimitEngine::new(
            Arc::new(KeyConcurrencyManager::new()),
            Arc::new(cc_lb_clock::SystemClock),
        ),
        "principal-test".to_owned(),
        "key-test".to_owned(),
        StoredApiKeyRecord {
            key_hash_b64: "key-test".to_owned(),
            status: KeyStatus::Active,
            ..StoredApiKeyRecord::default()
        },
    )
    .with_limit_cost_estimator(Arc::new(CatalogEstimator(catalog())));

    let body = json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}], "tools": tools});
    let mut request = messages_request(Bytes::from(body.to_string()));
    *request.uri_mut() = format!("/v1beta/models/{model}:generateContent")
        .parse()
        .unwrap();
    request
        .headers_mut()
        .insert(CONTENT_TYPE, "application/json".parse().unwrap());
    request
        .extensions_mut()
        .insert(ProviderScope(cc_lb_domain::Provider::Gemini));
    let auth = lifecycle.authenticate(request.headers()).await.unwrap();
    let response = lifecycle.handle(request, &auth).await.unwrap();
    let (status, _, _) = collect_body(response).await;
    assert_eq!(
        state.upstream_calls.load(Ordering::Relaxed),
        u64::from(status == StatusCode::OK)
    );
    status
}

fn window(kind: LimitKind, cap_micros: i64) -> Limit {
    Limit {
        kind,
        window_secs: 60,
        cap_micros,
    }
}

#[tokio::test]
async fn a_cost_limit_reserves_one_search_for_a_request_with_a_search_tool() {
    // The 4,000 token floor costs 4,000 micro-USD and one search 14,000.
    for tools in [
        json!([{"googleSearch": {}}]),
        json!([{"google_search": {}}, {"codeExecution": {}}]),
    ] {
        for (cap, admitted) in [(17_999, false), (18_000, true)] {
            let status = send(
                "gemini-search-test",
                tools.clone(),
                window(LimitKind::CostUsd, cap),
            )
            .await;
            assert_eq!(status == StatusCode::OK, admitted, "{tools} {cap} {status}");
        }
    }
    // A request that cannot search keeps its reservation.
    let functions = json!([{"functionDeclarations": [{"name": "googleSearch"}]}]);
    for (cap, admitted) in [(3_999, false), (4_000, true)] {
        let status = send(
            "gemini-search-test",
            functions.clone(),
            window(LimitKind::CostUsd, cap),
        )
        .await;
        assert_eq!(status == StatusCode::OK, admitted, "{cap} {status}");
    }
}

#[tokio::test]
async fn a_regional_surcharge_covers_tokens_but_not_the_search() {
    let mut regional = upstream(UpstreamKind::VertexCredential);
    regional.vertex = Some(cc_lb_domain::VertexUpstreamConfig {
        target: cc_lb_domain::VertexTarget::Regional {
            project_id: "project-1".into(),
            location: "us-central1".into(),
        },
        api_version: Default::default(),
        // Admission adds the surcharge only when the location can change.
        fallback_locations: vec!["us-east4".into()],
    });
    // 4,000 * 1.1 + 14,000
    for (cap, admitted) in [(18_399, false), (18_400, true)] {
        let status = send_to(
            regional.clone(),
            "gemini-search-test",
            json!([{"googleSearch": {}}]),
            window(LimitKind::CostUsd, cap),
        )
        .await;
        assert_eq!(status == StatusCode::OK, admitted, "{cap} {status}");
    }
}

#[tokio::test]
async fn a_missing_search_price_does_not_refuse_a_request() {
    let search = json!([{"googleSearch": {}}]);
    // The tokens are still reserved.
    for (cap, admitted) in [(3_999, false), (4_000, true)] {
        let limit = window(LimitKind::CostUsd, cap);
        let status = send("gemini-plain-test", search.clone(), limit).await;
        assert_eq!(status == StatusCode::OK, admitted, "{cap} {status}");
    }
    // Without a token price, a cost limit refuses the request as before.
    for tools in [search, json!([])] {
        let limit = window(LimitKind::CostUsd, 1_000_000);
        assert_eq!(
            send("gemini-unlisted-test", tools, limit).await,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
}
