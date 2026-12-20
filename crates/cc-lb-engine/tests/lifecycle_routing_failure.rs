use crate::common;

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use cc_lb_control::api_keys::principal_view::{DialectCache, PrincipalView, RouterPipelineCache};
use cc_lb_control::{DynamicViewBuilder, DynamicViewHolder};
use cc_lb_domain::{Principal, TerminalStrategy, UpstreamCandidate};
use cc_lb_engine::{Lifecycle, LifecycleConfig};
use cc_lb_routing::{FilterError, FilterOutput, FilterPlugin};
use cc_lb_storage_api::principal::{PrincipalKind as StoragePrincipalKind, PrincipalRecord};
use cc_lb_storage_api::upstream::{UpstreamKind as StorageUpstreamKind, UpstreamRecord};
use cc_lb_storage_api::{RequestEventStore, Storage as StorageTrait};
use cc_lb_storage_sqlite::SqliteStorage;
use http::StatusCode;
use serde_json::Value;
use url::Url;
use uuid::Uuid;

use common::{
    DispatchMode, MockDispatch, TestAuthn, TestLifecycleBus, TestState, collect_body,
    managed_key_id, messages_request,
};

#[tokio::test]
async fn no_candidates_after_filters_returns_503_and_logs_request_event()
-> Result<(), Box<dyn std::error::Error>> {
    let upstream_id = upstream_id(1);
    let filter_calls = Arc::new(Mutex::new(Vec::new()));
    let state = TestState::default();
    let _dir = tempfile::tempdir()?;
    let storage = Arc::new(sqlite_storage(&_dir, "lifecycle-routing-failure.sqlite").await?);
    let mut test_bus =
        TestLifecycleBus::new().with_assembler(Arc::clone(&storage) as Arc<dyn StorageTrait>);
    let lifecycle = lifecycle_with_pipeline(
        vec![Arc::new(KeepFilter {
            kept_upstream_ids: Vec::new(),
            calls: Arc::clone(&filter_calls),
        })],
        vec![upstream_record(upstream_id, "first")],
        state.clone(),
    )
    .with_event_bus(test_bus.bus_arc());

    let request = messages_request(Bytes::from_static(
        br#"{"model":"claude-test","messages":[],"max_tokens":16}"#,
    ));
    let auth = lifecycle
        .authenticate(request.headers())
        .await
        .expect("test request authenticates");
    let response = lifecycle.handle(request, &auth).await?;
    let (status, _headers, body) = collect_body(response).await;

    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let body: Value = serde_json::from_slice(&body)?;
    assert_eq!(body["error"]["type"], "route_no_upstream_after_filter");
    assert_eq!(state.upstream_calls.load(Ordering::Relaxed), 0);
    assert_eq!(
        filter_calls.lock().expect("filter calls lock").as_slice(),
        &[vec![upstream_id]]
    );

    test_bus.shutdown().await;
    let events = wait_for_events(storage.as_ref(), 1).await?;
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event.status, StatusCode::SERVICE_UNAVAILABLE.as_u16());
    assert_eq!(
        event.error_code.as_deref(),
        Some("route_no_upstream_after_filter")
    );
    assert_eq!(event.principal_id.as_deref(), Some("principal-test"));
    assert_eq!(event.key_id.as_deref(), Some(managed_key_id()));
    assert_eq!(event.principal_kind.as_deref(), Some("admin"));
    assert_eq!(event.model.as_deref(), Some("claude-test"));
    let diag_records = test_bus.diagnostics_records();
    assert_eq!(diag_records.len(), 1);
    let diag = &diag_records[0];
    let trace = diag.routing_trace.as_ref().expect("routing trace logged");
    assert_eq!(trace.stages.len(), 1);
    assert_eq!(trace.stages[0].stage_name, "drop-all");
    assert_eq!(trace.stages[0].upstream_id, None);
    assert_eq!(
        trace
            .terminal_decision
            .as_ref()
            .and_then(|decision| decision.upstream_id),
        None
    );
    assert!(diag.internal_errors.iter().any(|error| {
        error.message.as_deref() == Some("no upstream candidates remain after routing filters")
    }));
    Ok(())
}

async fn wait_for_events(
    storage: &dyn RequestEventStore,
    expected: usize,
) -> Result<Vec<cc_lb_storage_api::RequestEvent>, Box<dyn std::error::Error>> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let events = common::stored_request_events(storage).await?;
        if events.len() >= expected {
            return Ok(events);
        }
        if std::time::Instant::now() >= deadline {
            panic!("expected {expected} request event(s), got {}", events.len());
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

async fn sqlite_storage(
    dir: &tempfile::TempDir,
    file_name: &str,
) -> Result<SqliteStorage, Box<dyn std::error::Error>> {
    Ok(common::templated_sqlite_storage(
        &dir.path().join(file_name),
        Arc::new(cc_lb_clock::SystemClock),
    )
    .await?)
}

fn lifecycle_with_pipeline(
    filters: Vec<Arc<dyn FilterPlugin>>,
    records: Vec<UpstreamRecord>,
    state: TestState,
) -> Lifecycle {
    let principal_view = principal_view(filters);
    let authn = TestAuthn::with_principal_view(state.clone(), Arc::clone(&principal_view));
    let dispatcher = Arc::new(MockDispatch {
        state,
        mode: DispatchMode::Statuses(Arc::new(Mutex::new(vec![StatusCode::OK].into()))),
    });
    let view = DynamicViewBuilder::new(0)
        .signer_factory(Arc::new(authn.clone()))
        .principal_view(principal_view)
        .upstream_records(records)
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
    Arc::new(PrincipalView::from_db(
        &[PrincipalRecord {
            id: Uuid::from_u128(0xA11D),
            name: "principal-test".to_owned(),
            kind: StoragePrincipalKind::Admin,
            allowed_models: vec!["*".to_owned()],
            allowed_upstreams: Vec::new(),
            default_limits: Vec::new(),
            enabled: true,
            deleted_at_unix_secs: None,
            revision: 1,
            created_at_unix_secs: 0,
            updated_at_unix_secs: 0,
            router_terminal_strategy: TerminalStrategy::FirstPick,
            cache_keepalive: None,
            openai_oauth_compat: None,
        }],
        chains,
    ))
}

fn upstream_record(id: Uuid, name: &str) -> UpstreamRecord {
    UpstreamRecord {
        owner_epoch: 0,
        vertex: None,
        vertex_credential_type: None,
        vertex_quota_project_id: None,
        id,
        name: name.to_owned(),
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

fn upstream_id(index: u128) -> Uuid {
    Uuid::from_u128(index)
}

struct KeepFilter {
    kept_upstream_ids: Vec<Uuid>,
    calls: Arc<Mutex<Vec<Vec<Uuid>>>>,
}

impl FilterPlugin for KeepFilter {
    fn filter(
        &self,
        _ctx: &cc_lb_routing::RoutingContext,
        _principal: &Principal,
        candidates: &[UpstreamCandidate],
    ) -> Result<FilterOutput, FilterError> {
        self.calls.lock().expect("filter calls lock").push(
            candidates
                .iter()
                .map(|candidate| candidate.upstream_id)
                .collect(),
        );
        Ok(FilterOutput {
            kept_upstream_ids: self.kept_upstream_ids.clone(),
            reason: "drop-all removed every candidate".to_owned(),
            per_candidate_reasons: Vec::new(),
            subscription_preference: None,
        })
    }

    fn plugin_id(&self) -> Uuid {
        Uuid::nil()
    }

    fn plugin_name(&self) -> &str {
        "drop-all"
    }
}
