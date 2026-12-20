use crate::common::{managed_api_key, managed_authn};

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_control::api_keys::principal_view::{DialectCache, PrincipalView, RouterPipelineCache};
use cc_lb_control::{
    ApplyStatus, DynamicView, DynamicViewBuilder, DynamicViewHolder, UpstreamStatusEntry,
    UpstreamStatusSnapshot,
};
use cc_lb_domain::{Principal, TerminalStrategy, Upstream, UpstreamCandidate};
use cc_lb_engine::{
    ApiKeyAwareSignerFactory, Body, DispatchError, Lifecycle, LifecycleConfig, RequestKind,
    UpstreamDispatch, build_candidates,
};
use cc_lb_routing::{FilterError, FilterOutput, FilterPlugin};
use cc_lb_storage_api::principal::{PrincipalKind, PrincipalRecord};
use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamRecord};
use cc_lb_upstream::{
    RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError, SignerFactory,
    SigningCapability, UpstreamError,
};
use http::{Request, Response, StatusCode};
use url::Url;
use uuid::Uuid;

struct TestSignerFactory;

impl ApiKeyAwareSignerFactory for TestSignerFactory {
    fn with_router_choice(&self, _router_chosen_upstream_name: String) -> Arc<dyn SignerFactory> {
        Arc::new(Self)
    }
}

#[async_trait]
impl SignerFactory for TestSignerFactory {
    async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        Ok(Arc::new(TestSigner))
    }
}

struct TestSigner;

#[async_trait]
impl Signer for TestSigner {
    async fn sign(
        &self,
        shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        Ok(SignedRequest::from_shaped(shaped, capability))
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        RetryDecision::Fail
    }
}

struct TestDispatcher;

#[async_trait]
impl UpstreamDispatch for TestDispatcher {
    async fn dispatch(&self, _request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        Ok(Response::builder()
            .status(StatusCode::OK)
            .body(Body::from(Bytes::new()))
            .expect("test response builds"))
    }
}

#[test]
fn build_candidates_filters_by_principal_enabled_deleted_kind_and_sorts() {
    let allowed_low = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
    let allowed_mid = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
    let allowed_high = Uuid::parse_str("00000000-0000-0000-0000-000000000003").unwrap();
    let disabled = Uuid::parse_str("00000000-0000-0000-0000-000000000004").unwrap();
    let deleted = Uuid::parse_str("00000000-0000-0000-0000-000000000005").unwrap();
    let not_allowed = Uuid::parse_str("00000000-0000-0000-0000-000000000000").unwrap();

    let view = test_view(
        vec![
            principal("limited", vec![allowed_high, allowed_low, allowed_mid]),
            principal("all", Vec::new()),
        ],
        vec![
            upstream(allowed_high, UpstreamKind::AnthropicApiKey, true, None),
            upstream(disabled, UpstreamKind::AnthropicApiKey, false, None),
            upstream(allowed_mid, UpstreamKind::AnthropicOauth, true, None),
            upstream(deleted, UpstreamKind::AnthropicApiKey, true, Some(123)),
            upstream(not_allowed, UpstreamKind::AnthropicApiKey, true, None),
            upstream(allowed_low, UpstreamKind::AnthropicApiKey, true, None),
        ],
    );

    let limited = build_candidates(
        &view,
        "limited",
        RequestKind::AnthropicMessages,
        &[],
        &HashMap::new(),
        &cc_lb_clock::SystemClock,
    );
    assert_eq!(
        candidate_ids(&limited),
        vec![allowed_low, allowed_mid, allowed_high]
    );

    let all = build_candidates(
        &view,
        "all",
        RequestKind::AnthropicMessages,
        &[],
        &HashMap::new(),
        &cc_lb_clock::SystemClock,
    );
    assert_eq!(
        candidate_ids(&all),
        vec![not_allowed, allowed_low, allowed_mid, allowed_high]
    );

    assert!(
        build_candidates(
            &view,
            "missing",
            RequestKind::AnthropicMessages,
            &[],
            &HashMap::new(),
            &cc_lb_clock::SystemClock
        )
        .is_empty()
    );
}

#[test]
fn build_candidates_excludes_reconnect_required_oauth() {
    let reconnect_errors = ["status_400", "status_401", "refresh_token_expired"];
    let kept_errors = ["network", "status_429"];
    let mut upstreams = Vec::new();
    let mut expected_kept = Vec::new();
    for (index, error) in reconnect_errors.iter().enumerate() {
        let mut record = upstream(
            Uuid::from_u128(10 + index as u128),
            UpstreamKind::AnthropicOauth,
            true,
            None,
        );
        record.last_apply_error = Some((*error).to_owned());
        upstreams.push(record);
    }
    for (index, error) in kept_errors.iter().enumerate() {
        let id = Uuid::from_u128(20 + index as u128);
        let mut record = upstream(id, UpstreamKind::AnthropicOauth, true, None);
        record.last_apply_error = Some((*error).to_owned());
        upstreams.push(record);
        expected_kept.push(id);
    }
    let api_key_id = Uuid::from_u128(30);
    let mut api_key = upstream(api_key_id, UpstreamKind::AnthropicApiKey, true, None);
    api_key.last_apply_error = Some("status_401".to_owned());
    upstreams.push(api_key);
    expected_kept.push(api_key_id);
    let view = test_view(vec![principal("all", Vec::new())], upstreams);

    let candidates = build_candidates(
        &view,
        "all",
        RequestKind::AnthropicMessages,
        &[],
        &HashMap::new(),
        &cc_lb_clock::SystemClock,
    );

    assert_eq!(candidate_ids(&candidates), expected_kept);
}

#[test]
fn xai_and_openai_candidates_are_isolated() {
    let xai_key = Uuid::from_u128(10);
    let xai_oauth = Uuid::from_u128(11);
    let openai = Uuid::from_u128(12);
    let view = test_view(
        vec![principal("all", Vec::new())],
        vec![
            upstream(xai_key, UpstreamKind::XaiApiKey, true, None),
            upstream(xai_oauth, UpstreamKind::XaiOauth, true, None),
            upstream(openai, UpstreamKind::OpenaiApiKey, true, None),
        ],
    );
    for kind in [
        RequestKind::XaiResponses,
        RequestKind::XaiResponsesCompact,
        RequestKind::XaiChatCompletions,
        RequestKind::XaiModels,
    ] {
        assert_eq!(
            candidate_ids(&build_candidates(
                &view,
                "all",
                kind,
                &[],
                &HashMap::new(),
                &cc_lb_clock::SystemClock,
            )),
            vec![xai_key, xai_oauth],
        );
    }
    assert_eq!(
        candidate_ids(&build_candidates(
            &view,
            "all",
            RequestKind::OpenaiResponses,
            &[],
            &HashMap::new(),
            &cc_lb_clock::SystemClock,
        )),
        vec![openai],
    );

    let xai_oauth_api = Uuid::from_u128(13);
    let mut oauth_api_record = upstream(xai_oauth_api, UpstreamKind::XaiOauth, true, None);
    oauth_api_record.base_url = Some(Url::parse("https://api.x.ai/").unwrap());
    let xai_key_cli_proxy = Uuid::from_u128(14);
    let mut key_cli_proxy_record = upstream(xai_key_cli_proxy, UpstreamKind::XaiApiKey, true, None);
    key_cli_proxy_record.base_url = Some(Url::parse("https://cli-chat-proxy.grok.com/").unwrap());
    let image_view = test_view(
        vec![principal("all", Vec::new())],
        vec![
            upstream(xai_key, UpstreamKind::XaiApiKey, true, None),
            upstream(xai_oauth, UpstreamKind::XaiOauth, true, None),
            oauth_api_record,
            key_cli_proxy_record,
        ],
    );
    for kind in [RequestKind::XaiImages, RequestKind::XaiVideos] {
        assert_eq!(
            candidate_ids(&build_candidates(
                &image_view,
                "all",
                kind,
                &[],
                &HashMap::new(),
                &cc_lb_clock::SystemClock,
            )),
            vec![xai_key, xai_oauth, xai_oauth_api, xai_key_cli_proxy],
            "{kind:?} supports default cli-chat-proxy.grok.com and api.x.ai xai upstreams",
        );
    }
    for kind in [
        RequestKind::XaiImageModels,
        RequestKind::XaiResponsesCompact,
        RequestKind::XaiTts,
    ] {
        assert_eq!(
            candidate_ids(&build_candidates(
                &image_view,
                "all",
                kind,
                &[],
                &HashMap::new(),
                &cc_lb_clock::SystemClock,
            )),
            vec![xai_key, xai_oauth, xai_oauth_api],
            "{kind:?} allows default xai_oauth via api.x.ai auto-routing and rejects api-key pinned to cli-chat-proxy.grok.com",
        );
    }
}

#[test]
fn build_candidates_preserves_provider_specific_reconnect_latches() {
    for (kind, request_kind) in [
        (UpstreamKind::OpenaiOauth, RequestKind::OpenaiResponses),
        (UpstreamKind::XaiOauth, RequestKind::XaiResponses),
        (
            UpstreamKind::GeminiOauth,
            RequestKind::GeminiGenerateContent,
        ),
    ] {
        let latched_id = Uuid::from_u128(0x40);
        let transient_id = Uuid::from_u128(0x41);
        let mut latched = upstream(latched_id, kind, true, None);
        latched.last_apply_error = Some("status_401".to_owned());
        let mut transient = upstream(transient_id, kind, true, None);
        transient.last_apply_error = Some("network".to_owned());
        let view = test_view(vec![principal("all", Vec::new())], vec![latched, transient]);

        let candidates = build_candidates(
            &view,
            "all",
            request_kind,
            &[],
            &HashMap::new(),
            &cc_lb_clock::SystemClock,
        );

        assert_eq!(candidate_ids(&candidates), vec![transient_id], "{kind:?}");
    }
}

// #851: an upstream whose last apply errored cannot sign a request, so the
// candidate builder must drop it; `Active` entries and upstreams with no
// snapshot entry stay eligible.
#[test]
fn build_candidates_excludes_apply_status_error() {
    let oauth_error = Uuid::from_u128(1);
    let api_key_error = Uuid::from_u128(2);
    let oauth_active = Uuid::from_u128(3);
    let api_key_active = Uuid::from_u128(4);
    let no_status_entry = Uuid::from_u128(5);
    let records = vec![
        upstream(oauth_error, UpstreamKind::AnthropicOauth, true, None),
        upstream(api_key_error, UpstreamKind::AnthropicApiKey, true, None),
        upstream(oauth_active, UpstreamKind::AnthropicOauth, true, None),
        upstream(api_key_active, UpstreamKind::AnthropicApiKey, true, None),
        upstream(no_status_entry, UpstreamKind::AnthropicApiKey, true, None),
    ];
    let entry = |status: ApplyStatus| UpstreamStatusEntry {
        status,
        last_apply_error: None,
        last_apply_at_unix_secs: 0,
    };
    let entries = HashMap::from([
        (records[0].name.clone(), entry(ApplyStatus::Error)),
        (records[1].name.clone(), entry(ApplyStatus::Error)),
        (records[2].name.clone(), entry(ApplyStatus::Active)),
        (records[3].name.clone(), entry(ApplyStatus::Active)),
    ]);
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(TestSignerFactory))
        .principal_view(Arc::new(PrincipalView::from_db(
            &[principal("all", Vec::new())],
            HashMap::new(),
        )))
        .upstream_records(records)
        .upstream_status_snapshot(Arc::new(UpstreamStatusSnapshot {
            entries,
            applied_at_unix_secs: 0,
            revision_hash: 0,
        }))
        .build();

    let candidates = build_candidates(
        &view,
        "all",
        RequestKind::AnthropicMessages,
        &[],
        &HashMap::new(),
        &cc_lb_clock::SystemClock,
    );

    assert_eq!(
        candidate_ids(&candidates),
        vec![oauth_active, api_key_active, no_status_entry]
    );
}

#[tokio::test]
async fn lifecycle_filters_built_candidates_through_pipeline_before_terminal_strategy()
-> Result<(), Box<dyn std::error::Error>> {
    let first = Uuid::from_u128(1);
    let second = Uuid::from_u128(2);
    let third = Uuid::from_u128(3);
    let not_allowed = Uuid::from_u128(4);
    let filter_calls = Arc::new(Mutex::new(Vec::new()));
    let filter: Arc<dyn FilterPlugin> = Arc::new(KeepIdsFilter {
        kept_upstream_ids: vec![second, third],
        calls: Arc::clone(&filter_calls),
    });
    let pipeline = Arc::new(RouterPipelineCache {
        user_filters: vec![filter],
        terminal: TerminalStrategy::FirstPick,
        instantiation_error: None,
        provider_filters: None,
    });
    let mut chains = HashMap::new();
    chains.insert(
        "limited".to_owned(),
        (Some(pipeline), DialectCache::Inherit),
    );
    let principal_view = Arc::new(PrincipalView::from_db(
        &[principal("limited", vec![third, first, second])],
        chains,
    ));
    let view = test_view_with_principal_view(
        Arc::clone(&principal_view),
        vec![
            upstream(third, UpstreamKind::AnthropicApiKey, true, None),
            upstream(not_allowed, UpstreamKind::AnthropicApiKey, true, None),
            upstream(first, UpstreamKind::AnthropicApiKey, true, None),
            upstream(second, UpstreamKind::AnthropicApiKey, true, None),
        ],
    );

    let built = build_candidates(
        &view,
        "limited",
        RequestKind::AnthropicMessages,
        &[],
        &HashMap::new(),
        &cc_lb_clock::SystemClock,
    );
    assert_eq!(candidate_ids(&built), vec![first, second, third]);

    let authn = managed_authn("limited");
    let lifecycle = Lifecycle::new_with_dynamic_view(
        authn,
        Arc::new(DynamicViewHolder::new(view)),
        Arc::new(TestDispatcher),
        LifecycleConfig::default(),
        Arc::new(cc_lb_clock::SystemClock),
    );

    let request = Request::builder()
        .method("POST")
        .uri("/v1/messages")
        .header("x-api-key", managed_api_key())
        .body(Bytes::from_static(
            br#"{"model":"claude-test","messages":[],"max_tokens":1}"#,
        ))?;
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle.handle(request, &auth).await?;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        filter_calls.lock().expect("filter calls lock").as_slice(),
        &[vec![first, second, third]],
    );
    Ok(())
}

#[tokio::test]
async fn model_support_restores_unknown_but_not_rejected_candidates_after_policy_filter() {
    let ids = [Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3)];
    let calls = Arc::new(Mutex::new(Vec::new()));
    let pipeline = Arc::new(RouterPipelineCache {
        user_filters: vec![Arc::new(KeepIdsFilter {
            kept_upstream_ids: vec![ids[1]],
            calls: calls.clone(),
        })],
        terminal: TerminalStrategy::FirstPick,
        instantiation_error: None,
        provider_filters: None,
    });
    let principal_view = Arc::new(PrincipalView::from_db(
        &[principal("limited", vec![])],
        HashMap::from([(
            "limited".to_owned(),
            (Some(pipeline), DialectCache::Inherit),
        )]),
    ));
    let view = test_view_with_principal_view(
        principal_view,
        ids.iter()
            .map(|&id| upstream(id, UpstreamKind::AnthropicApiKey, true, None))
            .collect(),
    );
    let now = 1_750_000_000;
    for (id, row) in ids.into_iter().zip([
        serde_json::json!({"id":"claude-test","capabilities":{}}),
        serde_json::json!({"id":"another"}),
        serde_json::json!({"id":"claude-test","lifecycle":"retired"}),
    ]) {
        view.model_support.observe_catalog(
            view.upstream_by_id(id).unwrap(),
            &serde_json::json!({"data":[row]}),
            now,
        );
    }
    let lifecycle = Lifecycle::new_with_dynamic_view(
        managed_authn("limited"),
        Arc::new(DynamicViewHolder::new(view)),
        Arc::new(TestDispatcher),
        LifecycleConfig::default(),
        Arc::new(cc_lb_clock::TestClock::new_at_secs(now)),
    );
    let req = Request::post("/v1/messages")
        .header("x-api-key", managed_api_key())
        .body(Bytes::from_static(
            br#"{"model":"claude-test","messages":[],"max_tokens":1}"#,
        ))
        .unwrap();
    let auth = lifecycle.authenticate(req.headers()).await.unwrap();
    assert_eq!(
        lifecycle.handle(req, &auth).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(*calls.lock().unwrap(), [vec![ids[0]], vec![ids[0], ids[1]]]);
}

fn test_view(principals: Vec<PrincipalRecord>, upstreams: Vec<UpstreamRecord>) -> Arc<DynamicView> {
    test_view_with_principal_view(
        Arc::new(PrincipalView::from_db(
            &principals,
            std::collections::HashMap::new(),
        )),
        upstreams,
    )
}

fn test_view_with_principal_view(
    principal_view: Arc<PrincipalView>,
    upstreams: Vec<UpstreamRecord>,
) -> Arc<DynamicView> {
    DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(TestSignerFactory))
        .principal_view(principal_view)
        .upstream_records(upstreams)
        .build()
}

fn principal(name: &str, allowed_upstreams: Vec<Uuid>) -> PrincipalRecord {
    PrincipalRecord {
        id: Uuid::new_v4(),
        name: name.to_owned(),
        kind: PrincipalKind::Machine,
        allowed_models: Vec::new(),
        allowed_upstreams,
        default_limits: Vec::new(),
        enabled: true,
        deleted_at_unix_secs: None,
        revision: 1,
        created_at_unix_secs: 0,
        updated_at_unix_secs: 0,
        router_terminal_strategy: Default::default(),
        cache_keepalive: None,
        openai_oauth_compat: None,
    }
}

fn upstream(
    id: Uuid,
    kind: UpstreamKind,
    enabled: bool,
    deleted_at_unix_secs: Option<u64>,
) -> UpstreamRecord {
    UpstreamRecord {
        owner_epoch: 0,
        vertex: None,
        vertex_credential_type: None,
        vertex_quota_project_id: None,
        id,
        name: format!("upstream-{id}"),
        kind,
        base_url: None,
        enabled,
        oauth_credentials: None,
        oauth_never_refresh: false,
        api_key_ciphertext: None,
        last_apply_error: None,
        last_apply_at_unix_secs: None,
        deleted_at_unix_secs,
        revision: 1,
        oauth_token_generation: 0,
        created_at_unix_secs: 0,
        updated_at_unix_secs: 0,
        warmup_enabled: false,
        warmup_dialect_plugin: None,
        last_warmup_at_unix_secs: None,
        workspace_id: None,
        credential_mode: Default::default(),
        wif_config: None,
        wif_config_hash: None,
        billing_identity_revision: 0,
        wif_auth_revision: 0,
    }
}

fn candidate_ids(candidates: &[UpstreamCandidate]) -> Vec<Uuid> {
    candidates
        .iter()
        .map(|candidate| candidate.upstream_id)
        .collect()
}

struct KeepIdsFilter {
    kept_upstream_ids: Vec<Uuid>,
    calls: Arc<Mutex<Vec<Vec<Uuid>>>>,
}

impl FilterPlugin for KeepIdsFilter {
    fn filter(
        &self,
        _ctx: &cc_lb_routing::RoutingContext,
        _principal: &Principal,
        candidates: &[UpstreamCandidate],
    ) -> Result<FilterOutput, FilterError> {
        self.calls
            .lock()
            .expect("filter calls lock")
            .push(candidate_ids(candidates));
        Ok(FilterOutput {
            kept_upstream_ids: self
                .kept_upstream_ids
                .iter()
                .copied()
                .filter(|id| {
                    candidates
                        .iter()
                        .any(|candidate| candidate.upstream_id == *id)
                })
                .collect(),
            reason: "candidate-builder pipeline kept survivors".to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        })
    }

    fn plugin_id(&self) -> Uuid {
        Uuid::from_u128(0x2801)
    }

    fn plugin_name(&self) -> &str {
        "candidate-builder-keep-ids"
    }
}
