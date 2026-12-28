use crate::common;
use common::{DispatchMode, MockDispatch, TestAuthn, TestState, collect_body, messages_request};

use std::collections::HashMap;
use std::fmt::Debug;
use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use cc_lb_control::api_keys::principal_view::{
    DialectCache, PrincipalView, ProviderFilterChains, RouterPipelineCache, ShapePluginCache,
};
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder, RequestEventBus};
use cc_lb_domain::{Principal, Provider, TerminalStrategy, Upstream, UpstreamCandidate};
use cc_lb_engine::realtime_websocket::{RealtimeWebSocketKind, RealtimeWebSocketTarget};
use cc_lb_engine::{Lifecycle, LifecycleConfig};
use cc_lb_routing::{FilterError, FilterOutput, FilterPlugin};
use cc_lb_storage_api::upstream::{UpstreamKind as StorageUpstreamKind, UpstreamRecord};
use cc_lb_upstream::{
    DialectError, DialectShapeContext, ShapedRequest, ShapedRequestBuilder, UpstreamDialect,
};
use http::header::RETRY_AFTER;
use http::{HeaderValue, StatusCode};
use parking_lot::Mutex as ParkingMutex;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt as _};
use tracing_subscriber::{Layer, Registry};
use url::Url;
use uuid::Uuid;

const UNKNOWN_ALIAS_MESSAGE: &str = "unknown model alias, returning unchanged";

#[derive(Clone, Debug, Eq, PartialEq)]
struct CapturedWarning {
    message: String,
    model: Option<String>,
}

#[derive(Default)]
struct EventFields {
    message: Option<String>,
    model: Option<String>,
}

impl tracing::field::Visit for EventFields {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn Debug) {
        let value = format!("{value:?}");
        let value = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .map_or(value.clone(), str::to_owned);
        self.record(field, value);
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.record(field, value.to_owned());
    }
}

impl EventFields {
    fn record(&mut self, field: &tracing::field::Field, value: String) {
        match field.name() {
            "message" => self.message = Some(value),
            "model" => self.model = Some(value),
            _ => {}
        }
    }
}

#[derive(Clone)]
struct WarningLayer {
    warnings: Arc<Mutex<Vec<CapturedWarning>>>,
}

impl<S> Layer<S> for WarningLayer
where
    S: Subscriber,
{
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        if *event.metadata().level() != Level::WARN {
            return;
        }
        let mut fields = EventFields::default();
        event.record(&mut fields);
        let Some(message) = fields.message else {
            return;
        };
        self.warnings
            .lock()
            .expect("warning capture lock")
            .push(CapturedWarning {
                message,
                model: fields.model,
            });
    }
}

async fn capture_warnings<F, Fut, R>(operation: F) -> (R, Vec<CapturedWarning>)
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = R>,
{
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let layer = WarningLayer {
        warnings: Arc::clone(&warnings),
    };
    let dispatch = tracing::Dispatch::new(Registry::default().with(layer));
    let _guard = tracing::dispatcher::set_default(&dispatch);
    let result = operation().await;
    let warnings = warnings.lock().expect("warning capture lock").clone();
    (result, warnings)
}

#[tokio::test]
async fn pipeline_filters_candidates_before_terminal_strategy()
-> Result<(), Box<dyn std::error::Error>> {
    let upstream_id = default_upstream_id();
    let filter_calls = Arc::new(Mutex::new(Vec::new()));
    let state = TestState::default();
    let filters: Vec<Arc<dyn FilterPlugin>> = vec![Arc::new(RecordingFilter {
        name: "keep-default",
        calls: filter_calls.clone(),
        kept_upstream_ids: vec![upstream_id],
    })];
    let lifecycle = lifecycle_with_pipeline(filters, state.clone());

    let request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","messages":[]}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle.handle(request, &auth).await?;
    let (status, _headers, _body) = collect_body(response).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(state.upstream_calls.load(Ordering::Relaxed), 1);
    assert_eq!(
        filter_calls.lock().unwrap().as_slice(),
        &[vec![upstream_id]]
    );
    Ok(())
}

#[tokio::test]
async fn request_model_reaches_filters_without_prompt_cache_shadow()
-> Result<(), Box<dyn std::error::Error>> {
    let upstream_id = default_upstream_id();
    let canonical_models = Arc::new(ParkingMutex::new(Vec::new()));
    let state = TestState::default();
    let filters: Vec<Arc<dyn FilterPlugin>> = vec![Arc::new(RecordingModelFilter {
        canonical_models: canonical_models.clone(),
        kept_upstream_ids: vec![upstream_id],
    })];
    let lifecycle = lifecycle_with_pipeline(filters, state);

    let request = messages_request(Bytes::from_static(
        br#"{"model":"claude-fable-5","messages":[]}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle.handle(request, &auth).await?;
    let (status, _headers, _body) = collect_body(response).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(canonical_models.lock().as_slice(), &["claude-fable-5"]);
    Ok(())
}

#[tokio::test]
async fn trap_and_runtime_errors_fail_closed_and_skip_subsequent_stages()
-> Result<(), Box<dyn std::error::Error>> {
    for error_kind in [FilterErrorKind::Trap, FilterErrorKind::Runtime] {
        let upstream_id = default_upstream_id();
        let error_filter_calls = Arc::new(Mutex::new(Vec::new()));
        let keep_filter_calls = Arc::new(Mutex::new(Vec::new()));
        let state = TestState::default();
        let filters: Vec<Arc<dyn FilterPlugin>> = vec![
            Arc::new(ErrorFilter {
                name: error_kind.stage_name(),
                calls: error_filter_calls.clone(),
                error_kind,
            }),
            Arc::new(RecordingFilter {
                name: "after-error",
                calls: keep_filter_calls.clone(),
                kept_upstream_ids: vec![upstream_id],
            }),
        ];
        let lifecycle = lifecycle_with_pipeline(filters, state.clone());

        let request = messages_request(Bytes::from_static(
            br#"{"model":"claude-test","messages":[]}"#,
        ));
        let auth = lifecycle
            .authenticate(request.headers())
            .await
            .expect("test request authenticates");
        let response = lifecycle.handle(request, &auth).await?;
        let (status, _headers, _body) = collect_body(response).await;

        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(state.upstream_calls.load(Ordering::Relaxed), 0);
        assert_eq!(
            error_filter_calls.lock().unwrap().as_slice(),
            &[vec![upstream_id]]
        );
        assert!(
            keep_filter_calls.lock().unwrap().is_empty(),
            "downstream filter stages must not run after a filter failure"
        );
    }
    Ok(())
}

#[tokio::test]
async fn pool_saturated_filter_returns_503_with_retry_after()
-> Result<(), Box<dyn std::error::Error>> {
    let upstream_id = default_upstream_id();
    let error_filter_calls = Arc::new(Mutex::new(Vec::new()));
    let state = TestState::default();
    let filters: Vec<Arc<dyn FilterPlugin>> = vec![Arc::new(ErrorFilter {
        name: FilterErrorKind::PoolSaturated.stage_name(),
        calls: error_filter_calls.clone(),
        error_kind: FilterErrorKind::PoolSaturated,
    })];
    let lifecycle = lifecycle_with_pipeline(filters, state.clone());

    let request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","messages":[]}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle.handle(request, &auth).await?;
    let (status, headers, _body) = collect_body(response).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        headers.get(RETRY_AFTER).and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert_eq!(state.upstream_calls.load(Ordering::Relaxed), 0);
    assert_eq!(
        error_filter_calls.lock().unwrap().as_slice(),
        &[vec![upstream_id]]
    );
    Ok(())
}

#[tokio::test]
async fn invalid_filter_output_fails_closed_with_502_before_dispatch()
-> Result<(), Box<dyn std::error::Error>> {
    let state = TestState::default();
    let keep_filter_calls = Arc::new(Mutex::new(Vec::new()));
    let filters: Vec<Arc<dyn FilterPlugin>> = vec![
        Arc::new(BogusOutputFilter),
        Arc::new(RecordingFilter {
            name: "after-invalid",
            calls: keep_filter_calls.clone(),
            kept_upstream_ids: vec![default_upstream_id()],
        }),
    ];
    let lifecycle = lifecycle_with_pipeline(filters, state.clone());

    let request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","messages":[]}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle.handle(request, &auth).await?;
    let (status, _headers, _body) = collect_body(response).await;

    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(state.upstream_calls.load(Ordering::Relaxed), 0);
    assert!(keep_filter_calls.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn shape_failure_and_pool_saturation_fail_closed_before_dispatch()
-> Result<(), Box<dyn std::error::Error>> {
    for (dialect, expected_status, expect_retry_after) in [
        (
            Arc::new(FailDialect::Unsupported) as Arc<dyn UpstreamDialect>,
            StatusCode::BAD_GATEWAY,
            None,
        ),
        (
            Arc::new(FailDialect::PoolSaturated) as Arc<dyn UpstreamDialect>,
            StatusCode::SERVICE_UNAVAILABLE,
            Some("1"),
        ),
    ] {
        let state = TestState::default();
        let lifecycle = lifecycle_with_dialect(dialect, state.clone());
        let request = messages_request(Bytes::from_static(
            br#"{"model":"claude-test","messages":[]}"#,
        ));
        let auth = lifecycle
            .authenticate(request.headers())
            .await
            .expect("test request authenticates");
        let response = lifecycle.handle(request, &auth).await?;
        let (status, headers, _body) = collect_body(response).await;

        assert_eq!(status, expected_status);
        assert_eq!(
            headers.get(RETRY_AFTER).and_then(|v| v.to_str().ok()),
            expect_retry_after
        );
        assert_eq!(state.upstream_calls.load(Ordering::Relaxed), 0);
    }
    Ok(())
}

#[tokio::test]
async fn empty_stage_output_propagates_to_later_stages_and_terminal_strategy()
-> Result<(), Box<dyn std::error::Error>> {
    let upstream_id = default_upstream_id();
    let empty_filter_calls = Arc::new(Mutex::new(Vec::new()));
    let later_filter_calls = Arc::new(Mutex::new(Vec::new()));
    let state = TestState::default();
    let filters: Vec<Arc<dyn FilterPlugin>> = vec![
        Arc::new(RecordingFilter {
            name: "empty",
            calls: empty_filter_calls.clone(),
            kept_upstream_ids: Vec::new(),
        }),
        Arc::new(RecordingFilter {
            name: "later",
            calls: later_filter_calls.clone(),
            kept_upstream_ids: Vec::new(),
        }),
    ];
    let lifecycle = lifecycle_with_pipeline(filters, state.clone());

    let request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","messages":[]}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle.handle(request, &auth).await?;
    let (status, _headers, _body) = collect_body(response).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(state.upstream_calls.load(Ordering::Relaxed), 0);
    assert_eq!(
        empty_filter_calls.lock().unwrap().as_slice(),
        &[vec![upstream_id]]
    );
    assert_eq!(
        later_filter_calls.lock().unwrap().as_slice(),
        &[Vec::<Uuid>::new()]
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn realtime_provider_filters_see_bounded_precedence_identity_without_claude_ancestry()
-> Result<(), Box<dyn std::error::Error>> {
    let openai_id = Uuid::from_u128(2);
    let gemini_id = Uuid::from_u128(3);
    let openai_threads = Arc::new(Mutex::new(Vec::new()));
    let gemini_threads = Arc::new(Mutex::new(Vec::new()));
    let openai_models = Arc::new(Mutex::new(Vec::new()));
    let gemini_models = Arc::new(Mutex::new(Vec::new()));
    let openai_filter = Arc::new(RecordingIdentityFilter {
        name: "openai-identity",
        threads: Arc::clone(&openai_threads),
        canonical_models: Arc::clone(&openai_models),
        kept_upstream_ids: vec![openai_id],
    });
    let gemini_filter = Arc::new(RecordingIdentityFilter {
        name: "gemini-identity",
        threads: Arc::clone(&gemini_threads),
        canonical_models: Arc::clone(&gemini_models),
        kept_upstream_ids: vec![gemini_id],
    });
    let principal_view =
        principal_view_with_provider_filters(vec![openai_filter], vec![gemini_filter]);
    let authn = TestAuthn::with_principal_view(TestState::default(), principal_view.clone());
    let test_bus = common::TestLifecycleBus::new();
    let mut lifecycle_events = test_bus.bus.subscribe_lifecycle();
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(authn.clone()))
        .principal_view(principal_view)
        .upstream_records(vec![
            provider_upstream_record(
                openai_id,
                "openai-realtime",
                StorageUpstreamKind::OpenaiApiKey,
            ),
            provider_upstream_record(gemini_id, "gemini-live", StorageUpstreamKind::GeminiApiKey),
        ])
        .build();
    let lifecycle = Lifecycle::new_with_dynamic_view(
        authn.authn.clone(),
        Arc::new(DynamicViewHolder::new(view)),
        Arc::new(MockDispatch {
            state: authn.state.clone(),
            mode: DispatchMode::Statuses(Arc::new(Mutex::new(vec![StatusCode::OK].into()))),
        }),
        LifecycleConfig::default(),
        Arc::new(cc_lb_clock::SystemClock),
    )
    .with_event_bus(test_bus.bus_arc());
    let request = messages_request(Bytes::new());
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("websocket setup authenticates");
    let oversized = "x".repeat(513);

    for (kind, path, model, expected_provider, expected_threads) in [
        (
            RealtimeWebSocketKind::Openai,
            "/v1/realtime",
            "gpt-realtime",
            Provider::Openai,
            vec!["openai-top".to_owned(), "openai-fallback".to_owned()],
        ),
        (
            RealtimeWebSocketKind::Gemini,
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
            "gemini-live",
            Provider::Gemini,
            vec!["gemini-top".to_owned(), "gemini-fallback".to_owned()],
        ),
    ] {
        for (top, fallback, expected_thread) in [
            (
                expected_threads[0].clone(),
                "lower-priority-session".to_owned(),
                expected_threads[0].clone(),
            ),
            (
                oversized.clone(),
                expected_threads[1].clone(),
                expected_threads[1].clone(),
            ),
        ] {
            let mut headers = request.headers().clone();
            headers.insert(
                "x-claude-code-session-id",
                HeaderValue::from_str(&top).expect("identity header"),
            );
            headers.insert(
                "x-claude-session-id",
                HeaderValue::from_str(&fallback).expect("fallback identity header"),
            );
            headers.insert(
                "x-session-affinity",
                HeaderValue::from_static("lower-priority-affinity"),
            );
            headers.insert("x-session-id", HeaderValue::from_static("lowest-priority"));
            headers.insert(
                "x-claude-code-agent-id",
                HeaderValue::from_static("must-not-become-live-ancestry"),
            );
            headers.insert(
                "x-claude-code-parent-agent-id",
                HeaderValue::from_static("must-not-become-live-parent"),
            );

            let observation = lifecycle.begin_realtime_websocket(&auth, path);
            let (result, warnings) = capture_warnings(|| async {
                lifecycle
                    .prepare_realtime_websocket(
                        &auth,
                        observation,
                        kind,
                        &headers,
                        RealtimeWebSocketTarget {
                            path,
                            query: None,
                            model: Some(model),
                            codex_backend: false,
                        },
                        Bytes::from_static(br#"{"setup":{"type":"realtime"}}"#),
                    )
                    .await
            })
            .await;
            assert!(
                result.is_ok(),
                "{expected_provider:?} setup should route after filtering"
            );
            assert_eq!(
                warnings
                    .iter()
                    .filter(|warning| {
                        warning.message == UNKNOWN_ALIAS_MESSAGE
                            && warning.model.as_deref() == Some(model)
                    })
                    .count(),
                0,
                "{expected_provider:?} native setup model emitted alias warnings: {warnings:?}"
            );

            let parse = loop {
                let event = tokio::time::timeout(Duration::from_secs(1), lifecycle_events.recv())
                    .await
                    .expect("setup lifecycle event arrives")
                    .expect("lifecycle event stream remains open");
                if let cc_lb_lifecycle::LifecycleEvent::ParseCompleted {
                    result: Ok(info), ..
                } = event
                {
                    break info;
                }
            };
            assert_eq!(parse.model.as_deref(), Some(model));
            assert_eq!(parse.thread_id.as_deref(), Some(expected_thread.as_str()));
            assert_eq!(parse.claude_agent_id, None);
            assert_eq!(parse.claude_parent_agent_id, None);
            assert_eq!(parse.parent_session_id, None);
        }
    }

    assert_eq!(
        openai_threads.lock().unwrap().as_slice(),
        ["openai-top", "openai-fallback"]
    );
    assert_eq!(
        gemini_threads.lock().unwrap().as_slice(),
        ["gemini-top", "gemini-fallback"]
    );
    assert_eq!(
        openai_models.lock().unwrap().as_slice(),
        ["gpt-realtime", "gpt-realtime"]
    );
    assert_eq!(
        gemini_models.lock().unwrap().as_slice(),
        ["gemini-live", "gemini-live"]
    );
    Ok(())
}

fn lifecycle_with_pipeline(filters: Vec<Arc<dyn FilterPlugin>>, state: TestState) -> Lifecycle {
    let principal_view = principal_view(filters);
    let authn = TestAuthn::with_principal_view(state.clone(), principal_view.clone());
    let dispatcher = Arc::new(MockDispatch {
        state,
        mode: DispatchMode::Statuses(Arc::new(Mutex::new(vec![StatusCode::OK].into()))),
    });
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(authn.clone()))
        .principal_view(principal_view)
        .upstream_records(vec![test_upstream_record()])
        .build();
    Lifecycle::new_with_dynamic_view(
        authn.authn.clone(),
        Arc::new(DynamicViewHolder::new(view)),
        dispatcher,
        LifecycleConfig::default(),
        Arc::new(cc_lb_clock::SystemClock),
    )
}

fn principal_view(filters: Vec<Arc<dyn FilterPlugin>>) -> Arc<PrincipalView> {
    let pipeline = Arc::new(RouterPipelineCache {
        user_filters: filters,
        terminal: TerminalStrategy::FirstPick,
        instantiation_error: None,
        provider_filters: None,
    });
    let mut chains = HashMap::new();
    chains.insert(
        "principal-test".to_owned(),
        (Some(pipeline), DialectCache::Inherit),
    );
    Arc::new(PrincipalView::for_tests(
        "principal-test",
        true,
        vec!["*".to_owned()],
        Vec::new(),
        chains,
    ))
}

fn principal_view_with_provider_filters(
    openai: Vec<Arc<dyn FilterPlugin>>,
    gemini: Vec<Arc<dyn FilterPlugin>>,
) -> Arc<PrincipalView> {
    let pipeline = Arc::new(RouterPipelineCache {
        user_filters: Vec::new(),
        terminal: TerminalStrategy::FirstPick,
        instantiation_error: None,
        provider_filters: Some(ProviderFilterChains {
            anthropic: Vec::new(),
            openai,
            gemini,
            xai: Vec::new(),
            muse: Vec::new(),
        }),
    });
    let mut chains = HashMap::new();
    chains.insert(
        "principal-test".to_owned(),
        (Some(pipeline), DialectCache::Inherit),
    );
    Arc::new(PrincipalView::for_tests(
        "principal-test",
        true,
        vec!["*".to_owned()],
        Vec::new(),
        chains,
    ))
}

fn provider_upstream_record(id: Uuid, name: &str, kind: StorageUpstreamKind) -> UpstreamRecord {
    UpstreamRecord {
        id,
        name: name.to_owned(),
        kind,
        base_url: Some(Url::parse("http://upstream.local/").expect("test URL parses")),
        enabled: true,
        api_key_ciphertext: Some(Vec::new()),
        revision: 1,
        ..UpstreamRecord::default()
    }
}

fn test_upstream_record() -> UpstreamRecord {
    UpstreamRecord {
        owner_epoch: 0,
        vertex: None,
        vertex_credential_type: None,
        vertex_quota_project_id: None,
        id: default_upstream_id(),
        name: "test-upstream".to_owned(),
        kind: StorageUpstreamKind::AnthropicApiKey,
        base_url: Some(Url::parse("http://upstream.local/").expect("test URL parses")),
        enabled: true,
        oauth_credentials: None,
        oauth_never_refresh: false,
        api_key_ciphertext: Some(Vec::new()),
        last_apply_error: None,
        last_apply_at_unix_secs: None,
        deleted_at_unix_secs: None,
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

fn default_upstream_id() -> Uuid {
    Uuid::parse_str("00000000-0000-0000-0000-000000000001").expect("default upstream id parses")
}

struct RecordingIdentityFilter {
    name: &'static str,
    threads: Arc<Mutex<Vec<String>>>,
    canonical_models: Arc<Mutex<Vec<String>>>,
    kept_upstream_ids: Vec<Uuid>,
}

impl FilterPlugin for RecordingIdentityFilter {
    fn filter(
        &self,
        ctx: &cc_lb_routing::RoutingContext,
        _principal: &Principal,
        _candidates: &[UpstreamCandidate],
    ) -> Result<FilterOutput, FilterError> {
        self.threads.lock().unwrap().push(
            ctx.thread_id
                .clone()
                .expect("thread identity reaches filter"),
        );
        self.canonical_models
            .lock()
            .unwrap()
            .push(ctx.canonical_model_id.clone());
        Ok(FilterOutput {
            kept_upstream_ids: self.kept_upstream_ids.clone(),
            reason: format!("{} kept identity", self.name),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        })
    }

    fn plugin_id(&self) -> Uuid {
        Uuid::nil()
    }

    fn plugin_name(&self) -> &str {
        self.name
    }
}

struct RecordingFilter {
    name: &'static str,
    calls: Arc<Mutex<Vec<Vec<Uuid>>>>,
    kept_upstream_ids: Vec<Uuid>,
}

impl FilterPlugin for RecordingFilter {
    fn filter(
        &self,
        _ctx: &cc_lb_routing::RoutingContext,
        _principal: &Principal,
        candidates: &[UpstreamCandidate],
    ) -> Result<FilterOutput, FilterError> {
        self.calls.lock().unwrap().push(
            candidates
                .iter()
                .map(|candidate| candidate.upstream_id)
                .collect(),
        );
        Ok(FilterOutput {
            kept_upstream_ids: self.kept_upstream_ids.clone(),
            reason: format!("{} kept {}", self.name, self.kept_upstream_ids.len()),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        })
    }

    fn plugin_id(&self) -> Uuid {
        Uuid::nil()
    }

    fn plugin_name(&self) -> &str {
        self.name
    }
}
struct RecordingModelFilter {
    canonical_models: Arc<ParkingMutex<Vec<String>>>,
    kept_upstream_ids: Vec<Uuid>,
}

impl FilterPlugin for RecordingModelFilter {
    fn filter(
        &self,
        ctx: &cc_lb_routing::RoutingContext,
        _principal: &Principal,
        _candidates: &[UpstreamCandidate],
    ) -> Result<FilterOutput, FilterError> {
        self.canonical_models
            .lock()
            .push(ctx.canonical_model_id.clone());
        Ok(FilterOutput {
            kept_upstream_ids: self.kept_upstream_ids.clone(),
            reason: "record:model".to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        })
    }

    fn plugin_id(&self) -> Uuid {
        Uuid::nil()
    }

    fn plugin_name(&self) -> &str {
        "record-model"
    }
}

struct ErrorFilter {
    name: &'static str,
    calls: Arc<Mutex<Vec<Vec<Uuid>>>>,
    error_kind: FilterErrorKind,
}

impl FilterPlugin for ErrorFilter {
    fn filter(
        &self,
        _ctx: &cc_lb_routing::RoutingContext,
        _principal: &Principal,
        candidates: &[UpstreamCandidate],
    ) -> Result<FilterOutput, FilterError> {
        self.calls.lock().unwrap().push(
            candidates
                .iter()
                .map(|candidate| candidate.upstream_id)
                .collect(),
        );
        match self.error_kind {
            FilterErrorKind::Trap => Err(FilterError::Trap {
                reason: "trap fixture".to_owned(),
            }),
            FilterErrorKind::Runtime => Err(FilterError::Runtime {
                reason: "runtime fixture".to_owned(),
            }),
            FilterErrorKind::PoolSaturated => Err(FilterError::PoolSaturated {
                reason: "instance pool saturated".to_owned(),
            }),
        }
    }

    fn plugin_id(&self) -> Uuid {
        Uuid::nil()
    }

    fn plugin_name(&self) -> &str {
        self.name
    }
}

#[derive(Clone, Copy)]
enum FilterErrorKind {
    Trap,
    Runtime,
    PoolSaturated,
}

impl FilterErrorKind {
    fn stage_name(self) -> &'static str {
        match self {
            Self::Trap => "trap-filter",
            Self::Runtime => "runtime-filter",
            Self::PoolSaturated => "pool-saturated-filter",
        }
    }
}

struct BogusOutputFilter;

impl FilterPlugin for BogusOutputFilter {
    fn filter(
        &self,
        _ctx: &cc_lb_routing::RoutingContext,
        _principal: &Principal,
        _candidates: &[UpstreamCandidate],
    ) -> Result<FilterOutput, FilterError> {
        Ok(FilterOutput {
            kept_upstream_ids: vec![Uuid::new_v4()],
            reason: "bogus".to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        })
    }

    fn plugin_id(&self) -> Uuid {
        Uuid::nil()
    }

    fn plugin_name(&self) -> &str {
        "bogus-output-filter"
    }
}

enum FailDialect {
    Unsupported,
    PoolSaturated,
}

impl UpstreamDialect for FailDialect {
    fn shape(
        &self,
        _context: &DialectShapeContext,
        _upstream: &Upstream,
        _principal: &Principal,
        _builder: &mut ShapedRequestBuilder,
    ) -> Result<ShapedRequest, DialectError> {
        match self {
            Self::Unsupported => Err(DialectError::UnsupportedRequest {
                reason: "shape fixture failure".to_owned(),
            }),
            Self::PoolSaturated => Err(DialectError::PoolSaturated {
                reason: "store pool saturated".to_owned(),
            }),
        }
    }
}

fn lifecycle_with_dialect(dialect: Arc<dyn UpstreamDialect>, state: TestState) -> Lifecycle {
    let mut chains = HashMap::new();
    chains.insert(
        "principal-test".to_owned(),
        (None, DialectCache::Explicit(ShapePluginCache { dialect })),
    );
    let principal_view = Arc::new(PrincipalView::for_tests(
        "principal-test",
        true,
        vec!["*".to_owned()],
        Vec::new(),
        chains,
    ));
    let authn = TestAuthn::with_principal_view(state.clone(), principal_view.clone());
    let dispatcher = Arc::new(MockDispatch {
        state,
        mode: DispatchMode::Statuses(Arc::new(Mutex::new(vec![StatusCode::OK].into()))),
    });
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(authn.clone()))
        .principal_view(principal_view)
        .upstream_records(vec![test_upstream_record()])
        .build();
    Lifecycle::new_with_dynamic_view(
        authn.authn.clone(),
        Arc::new(DynamicViewHolder::new(view)),
        dispatcher,
        LifecycleConfig::default(),
        Arc::new(cc_lb_clock::SystemClock),
    )
}
