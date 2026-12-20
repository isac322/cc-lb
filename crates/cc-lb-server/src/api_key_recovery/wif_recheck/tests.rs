use std::sync::Arc;

use cc_lb_clock::TestClock;
use cc_lb_domain::{OpenaiSubjectTokenType, WifConfig, WifExchangeConfig};
use cc_lb_storage_api::upstream::{WIF_RECONFIGURATION_REQUIRED, WifRecheckState, WifRecheckStore};
use cc_lb_storage_api::{
    ApiKeyAccessWrite, ApiKeyCapabilities, ApiKeyClass, ApiKeyOrgCapability, ApiKeyStop,
    ApiKeyStopReason, AuditQueryScope, AuditStore, MetaStore, Provider, ProviderReportState,
    UpstreamApiKeyStore, UpstreamHealthStateStore, UpstreamKind, UpstreamStatusUpdate,
    UpstreamUpdate, UpstreamWifCreate,
};
use cc_lb_storage_sqlite::{SqliteStorage, open_sqlite};

use super::*;

async fn setup() -> (SqliteStorage, Arc<TestClock>, UpstreamRecord) {
    let clock = Arc::new(TestClock::new_at_secs(1_800_000_000));
    let db = open_sqlite("sqlite::memory:", clock.clone()).await.unwrap();
    db.initialize().await.unwrap();
    let upstream = db
        .create_wif(UpstreamWifCreate {
            id: Uuid::new_v4(),
            name: "delegated-recheck".into(),
            kind: UpstreamKind::OpenaiApiKey,
            base_url: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_quota_project_id: None,
            wif_config: WifConfig::for_identity(
                "test-identity",
                WifExchangeConfig::OpenaiRfc8693 {
                    identity_provider_id: "idp_demo01".into(),
                    service_account_id: "user-demo01".into(),
                    subject_token_type: OpenaiSubjectTokenType::Jwt,
                    expected_audience: "https://api.openai.com/v1".into(),
                },
            ),
        })
        .await
        .unwrap();
    (db, clock, upstream)
}

async fn current(db: &SqliteStorage, id: Uuid) -> UpstreamRecord {
    UpstreamStore::get_by_id(db, id).await.unwrap().unwrap()
}

async fn status(db: &SqliteStorage, id: Uuid) -> WifRecheckState {
    db.get_wif_recheck(id, None).await.unwrap().unwrap().status
}

async fn enqueue(db: &SqliteStorage, upstream: &UpstreamRecord) -> Uuid {
    db.enqueue_wif_recheck(upstream.id, upstream.revision, "operator")
        .await
        .unwrap()
}

#[tokio::test]
async fn recheck_rejection_latches_but_exchange_only_reschedules_billing() {
    let (db, _, upstream) = setup().await;
    let generation = Uuid::new_v4();
    assert!(
        db.record_api_key_stop(&ApiKeyStop {
            upstream_id: upstream.id,
            revision: upstream.revision,
            billing_identity_revision: upstream.billing_identity_revision,
            reason: ApiKeyStopReason::Billing,
            billing_kind: Some("credits_exhausted".into()),
            model: "gpt-5-mini".into(),
            generation,
            failures: 0,
        })
        .await
        .unwrap()
    );

    let first = enqueue(&db, &upstream).await;
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Pending);
    assert_eq!(enqueue(&db, &upstream).await, first);
    assert!(
        process_due(&db, |_| async { WifRecheckOutcome::Terminal })
            .await
            .unwrap()
    );
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Rejected);
    let terminal = current(&db, upstream.id).await;
    assert_eq!(
        terminal.last_apply_error.as_deref(),
        Some(WIF_RECONFIGURATION_REQUIRED)
    );
    assert!(
        db.claim_api_key_probe(Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );

    assert_ne!(enqueue(&db, &terminal).await, first);
    assert!(
        process_due(&db, |_| async { WifRecheckOutcome::Unreachable })
            .await
            .unwrap()
    );
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Unreachable);
    assert_eq!(
        current(&db, upstream.id).await.last_apply_error,
        terminal.last_apply_error
    );

    enqueue(&db, &terminal).await;
    assert!(
        process_due(&db, |_| async { WifRecheckOutcome::Exchanged })
            .await
            .unwrap()
    );
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Ok);
    let restored = current(&db, upstream.id).await;
    assert!(restored.last_apply_error.is_none());
    assert!(restored.revision > terminal.revision);
    let billing = db
        .claim_api_key_probe(Uuid::new_v4())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(billing.generation, generation);
    assert_eq!(billing.reason, ApiKeyStopReason::Billing);
    let audit = db
        .query_recent_audit(AuditQueryScope::All, 0, 1_800_000_001, 10, true)
        .await
        .unwrap();
    let outcomes: Vec<_> = audit
        .iter()
        .map(|row| row.payload.as_ref().unwrap()["verdict"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, ["ok", "unreachable", "rejected"]);
    assert_eq!(audit[2].request_id, first.to_string());
    let historical = db
        .get_wif_recheck(upstream.id, Some(first))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(historical.recheck_id, first);
    assert_eq!(historical.status, WifRecheckState::Rejected);
}

#[tokio::test]
async fn new_revision_prevents_dispatch_and_fences_an_inflight_result() {
    let (db, _, upstream) = setup().await;
    enqueue(&db, &upstream).await;
    let renamed = db
        .update(
            upstream.id,
            upstream.revision,
            UpstreamUpdate {
                name: Some("new-revision".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Superseded);
    assert!(
        process_due(&db, |_| async {
            panic!("superseded credential must not be acquired");
        })
        .await
        .unwrap()
    );
    assert!(
        db.enqueue_wif_recheck(upstream.id, upstream.revision, "operator")
            .await
            .is_err()
    );
    enqueue(&db, &renamed).await;
    let concurrent = &db;
    assert!(
        process_due(&db, |record| async move {
            concurrent
                .update(
                    record.id,
                    record.revision,
                    UpstreamUpdate {
                        enabled: Some(false),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            WifRecheckOutcome::Terminal
        })
        .await
        .unwrap()
    );
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Superseded);
    let disabled = current(&db, upstream.id).await;
    assert!(!disabled.enabled);
    assert!(disabled.last_apply_error.is_none());
    enqueue(&db, &disabled).await;
    assert!(
        process_due(&db, |_| async { WifRecheckOutcome::Exchanged })
            .await
            .unwrap()
    );
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Ok);
    let verified = current(&db, upstream.id).await;
    assert_eq!(verified.revision, disabled.revision + 1);
    assert_eq!(verified.wif_auth_revision, verified.revision);
    assert_eq!(
        verified.billing_identity_revision,
        disabled.billing_identity_revision
    );
    assert!(!verified.enabled);
}

#[tokio::test]
async fn explicit_verified_recheck_restores_disabled_credential_without_dispatching_billing() {
    let (db, clock, upstream) = setup().await;
    assert!(
        db.record_api_key_stop(&ApiKeyStop {
            upstream_id: upstream.id,
            revision: upstream.revision,
            billing_identity_revision: upstream.billing_identity_revision,
            reason: ApiKeyStopReason::Billing,
            billing_kind: None,
            model: "gpt-5-mini".into(),
            generation: Uuid::new_v4(),
            failures: 0,
        })
        .await
        .unwrap()
    );
    db.set_status(
        upstream.id,
        UpstreamStatusUpdate {
            last_apply_error: Some(Some(WIF_RECONFIGURATION_REQUIRED.to_owned())),
            expected_spec_revision: Some(upstream.revision),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let terminal = current(&db, upstream.id).await;
    let disabled = db
        .update(
            terminal.id,
            terminal.revision,
            UpstreamUpdate {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    enqueue(&db, &disabled).await;
    assert!(
        process_due(&db, |_| async { WifRecheckOutcome::Unreachable })
            .await
            .unwrap()
    );
    assert_eq!(
        current(&db, upstream.id).await.last_apply_error.as_deref(),
        Some(WIF_RECONFIGURATION_REQUIRED)
    );
    enqueue(&db, &disabled).await;
    assert!(
        process_due(&db, |_| async { WifRecheckOutcome::Exchanged })
            .await
            .unwrap()
    );
    let restored = current(&db, upstream.id).await;
    assert!(!restored.enabled);
    assert!(restored.last_apply_error.is_none());
    clock.advance_secs(600);
    assert!(
        db.claim_api_key_probe(Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        db.wif_billing_state(upstream.id, restored.revision)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn expired_or_reclaimed_lease_cannot_apply_a_terminal_rejection() {
    let (db, clock, upstream) = setup().await;
    let id = enqueue(&db, &upstream).await;
    let first = db.claim_wif_recheck(Uuid::new_v4()).await.unwrap().unwrap();
    assert!(
        db.claim_wif_recheck(Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    clock.advance_secs(60);
    let second = db.claim_wif_recheck(Uuid::new_v4()).await.unwrap().unwrap();
    assert_eq!(second.recheck_id, id);
    assert!(
        !db.finish_wif_recheck(first, WifRecheckOutcome::Terminal)
            .await
            .unwrap()
    );
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Pending);
    assert!(current(&db, upstream.id).await.last_apply_error.is_none());

    clock.advance_secs(240);
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Unreachable);
    assert!(
        db.claim_wif_recheck(Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !db.finish_wif_recheck(second, WifRecheckOutcome::Terminal)
            .await
            .unwrap()
    );
    assert_ne!(enqueue(&db, &upstream).await, id);
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Pending);
}

#[test]
fn exchange_rejections_do_not_masquerade_as_outages_or_latch() {
    for code in [
        MintError::InvalidGrant,
        MintError::InvalidClient,
        MintError::Unauthorized,
        MintError::PermissionDenied,
    ] {
        assert_eq!(
            classify_error(&WifError::Stage2(code)),
            WifRecheckOutcome::Rejected
        );
    }
    assert_eq!(
        classify_error(&WifError::Iam(MintError::IamUnauthorized)),
        WifRecheckOutcome::Rejected
    );
    assert_eq!(
        classify_error(&WifError::InvalidSubjectToken("fixture".into())),
        WifRecheckOutcome::Rejected
    );
    assert_eq!(
        classify_error(&WifError::AudienceMismatch("fixture".into())),
        WifRecheckOutcome::Rejected
    );
    assert_eq!(
        classify_error(&WifError::Stage2(MintError::UnauthorizedClient)),
        WifRecheckOutcome::Terminal
    );
    for error in [
        WifError::Transport(TransportError::Network),
        WifError::Transport(TransportError::Timeout),
        WifError::Stage2(MintError::InvalidGrantClockSkew),
        WifError::Stage2(MintError::Transport),
        WifError::Stage1("untyped platform failure".into()),
    ] {
        assert_eq!(classify_error(&error), WifRecheckOutcome::Unreachable);
    }
}

#[derive(Debug, Default)]
struct ExchangeFixture(std::sync::atomic::AtomicUsize);

#[async_trait::async_trait]
impl cc_lb_wif::Stage2Transport for ExchangeFixture {
    async fn post(
        &self,
        request: cc_lb_wif::Stage2Request,
    ) -> Result<cc_lb_wif::Stage2Response, cc_lb_credential_runtime::TransportError> {
        assert_eq!(request.url.host_str(), Some("api.anthropic.com"));
        assert_eq!(request.url.path(), "/v1/oauth/token");
        let previous_calls = self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (status, body) = if previous_calls == 0 {
            (400, br#"{"error":"unauthorized_client"}"#.as_slice())
        } else {
            (200, br#"{"access_token":"fixture-bearer","token_type":"Bearer","expires_in":1200,"scope":"workspace:developer"}"#.as_slice())
        };
        Ok(cc_lb_wif::Stage2Response {
            status,
            headers: Vec::new(),
            body: body.to_vec(),
        })
    }
}

#[tokio::test]
async fn worker_uses_the_saved_subject_and_fixed_exchange_not_the_upstream_host() {
    use std::sync::atomic::Ordering;

    let (db, _, other_upstream) = setup().await;
    let fixture_dir = tempfile::tempdir().unwrap();
    let subject_path = fixture_dir.path().join("subject.jwt");
    std::fs::write(
        &subject_path,
        "eyJhbGciOiJSUzI1NiJ9.eyJhdWQiOiJodHRwczovL2FwaS5hbnRocm9waWMuY29tIiwiZXhwIjo0MTAyNDQ0ODAwfQ.sig",
    ).unwrap();
    let transport = Arc::new(ExchangeFixture::default());
    let mut runtime = CredentialRuntime::new(Arc::new(db.clone()));
    runtime.wif_config.enabled = true;
    runtime.wif_config.allowed_file_roots = vec![fixture_dir.path().to_owned()];
    runtime.wif_stage2_transport = transport.clone();
    let upstream = db
        .create_wif(UpstreamWifCreate {
            id: Uuid::new_v4(),
            name: "anthropic-delegated-recheck".into(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_quota_project_id: None,
            wif_config: WifConfig::inline(
                cc_lb_domain::WifSubjectSource::File {
                    path: subject_path.to_str().unwrap().to_owned(),
                },
                WifExchangeConfig::AnthropicRfc7523 {
                    federation_rule_id: "fdrl_TestRecheck".into(),
                    organization_id: "org_test".into(),
                    service_account_id: "svac_TestRecheck".into(),
                    workspace_id: None,
                    expected_audience: "https://api.anthropic.com".into(),
                },
            ),
        })
        .await
        .unwrap();

    let mut disallowed = upstream.clone();
    disallowed.base_url = Some("https://outside-policy.invalid".parse().unwrap());
    assert_eq!(
        verify(&runtime, disallowed).await,
        WifRecheckOutcome::Rejected
    );
    assert_eq!(transport.0.load(Ordering::Relaxed), 0);

    let first = enqueue(&db, &upstream).await;
    assert!(
        db.get_wif_recheck(other_upstream.id, Some(first))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        process_due(&db, |record| verify(&runtime, record))
            .await
            .unwrap()
    );
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Rejected);
    let rejected = current(&db, upstream.id).await;
    assert_eq!(
        rejected.last_apply_error.as_deref(),
        Some(WIF_RECONFIGURATION_REQUIRED)
    );

    enqueue(&db, &rejected).await;
    assert!(
        process_due(&db, |record| verify(&runtime, record))
            .await
            .unwrap()
    );
    assert_eq!(status(&db, upstream.id).await, WifRecheckState::Ok);
    assert!(current(&db, upstream.id).await.last_apply_error.is_none());
    assert_eq!(transport.0.load(Ordering::Relaxed), 2);

    // A later check of an already healthy credential must still permit a
    // fresh reporting poll instead of leaving a cached denial latched.
    let healthy = current(&db, upstream.id).await;
    let now = 1_800_000_000;
    db.write_api_key_access(
        healthy.id,
        healthy.revision,
        &ApiKeyAccessWrite {
            verified: true,
            key_class: ApiKeyClass::Unknown,
            key_hint: String::new(),
            api_key_id: None,
            needs_workspace: false,
            capabilities: ApiKeyCapabilities::not_checked(),
            remediation: Vec::new(),
            usage_report_state: Some(ApiKeyOrgCapability::Denied),
            provider: Some(Provider::Anthropic),
            project_id: None,
            project_source: None,
            provider_report_state: Some(ProviderReportState::Denied),
            provider_report_status_metadata: Some("scope denied".to_owned()),
            wif_principal: None,
            last_error: None,
            checked_at_unix_secs: None,
            last_attempt_at_unix_secs: now,
        },
    )
    .await
    .unwrap();
    let old_access = db.get_api_key_details(healthy.id).await.unwrap().unwrap();
    assert!(
        db.list_api_key_usage_poll_candidates(now, Some(healthy.id), 1)
            .await
            .unwrap()
            .is_empty()
    );

    enqueue(&db, &healthy).await;
    assert!(
        process_due(&db, |_| async { WifRecheckOutcome::Rejected })
            .await
            .unwrap()
    );
    let unchanged = db.get_api_key_details(healthy.id).await.unwrap().unwrap();
    assert_eq!(unchanged.access_revision, old_access.access_revision);
    assert_eq!(
        unchanged.usage_report_state,
        Some(ApiKeyOrgCapability::Denied)
    );

    enqueue(&db, &healthy).await;
    assert!(
        process_due(&db, |record| verify(&runtime, record))
            .await
            .unwrap()
    );
    let checked = current(&db, healthy.id).await;
    assert_eq!(checked.revision, healthy.revision + 1);
    assert_eq!(checked.wif_auth_revision, checked.revision);
    assert_eq!(checked.owner_epoch, healthy.owner_epoch);
    let candidates = db
        .list_api_key_usage_poll_candidates(now, Some(healthy.id), 1)
        .await
        .unwrap();
    let [candidate] = candidates.as_slice() else {
        panic!("the denied usage poll must be eligible again");
    };
    let resumed = candidate.details.as_ref().unwrap();
    assert!(resumed.access_revision > old_access.access_revision);
    assert!(resumed.usage_report_state.is_none());
    assert!(resumed.provider_report_state.is_none());
    assert!(resumed.provider_report_status_metadata.is_none());
    assert_eq!(transport.0.load(Ordering::Relaxed), 3);
}
