//! Persist attempt-level API key rejections independently of final request logs.
//! Probes never borrow client traffic and never compete with the stop writer.
mod half_open;
mod probe;
mod wif_recheck;

use std::sync::Arc;
use std::time::Duration;

use cc_lb_aead::AeadService;
use cc_lb_clock::{Clock, ClockHandle};
use cc_lb_control::anthropic_api_key::AnthropicOrgApi;
use cc_lb_control::api_key_stops::ApiKeyStops;
use cc_lb_domain::CredentialMode;
use cc_lb_storage_api::{
    ApiKeyAccessWrite, ApiKeyCapabilities, ApiKeyInference, ApiKeyProbeOutcome, ApiKeyStop,
    ChangeChannel, ChangeEvent, Storage, StorageError, StorageResult, UpstreamHealthStateStore,
    UpstreamKind, UpstreamStore,
};
use tokio::sync::broadcast;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::dynamic_view_builder::CredentialRuntime;
use probe::ProbeResult;

async fn flush(stops: &ApiKeyStops, storage: &dyn UpstreamHealthStateStore) {
    for stop in stops.pending() {
        match storage.record_api_key_stop(&stop).await {
            Ok(_) => stops.acknowledge(&stop),
            Err(error) => {
                tracing::warn!(%error, upstream_id = %stop.upstream_id, "could not persist API key rejection")
            }
        }
    }
}

/// Stores the access fact learned from client traffic. A changed spec makes
/// the observation void, so a conflict is final.
async fn flush_subscription_only(stops: &ApiKeyStops, storage: &dyn Storage) {
    for (upstream_id, revision) in stops.pending_subscription_only() {
        match store_subscription_only(storage, upstream_id, revision).await {
            Ok(()) | Err(StorageError::Conflict { .. }) => {
                stops.acknowledge_subscription_only(upstream_id, revision);
            }
            Err(error) => {
                tracing::warn!(%error, %upstream_id, "could not persist API key client restriction")
            }
        }
    }
}

async fn store_subscription_only(
    storage: &dyn Storage,
    upstream_id: Uuid,
    revision: u64,
) -> StorageResult<()> {
    let Some(details) = storage.get_api_key_details(upstream_id).await? else {
        return Ok(());
    };
    if details.capabilities.inference == ApiKeyInference::SubscriptionOnly {
        return Ok(());
    }
    let now = u64::try_from(chrono::Utc::now().timestamp()).unwrap_or_default();
    storage
        .write_api_key_access(
            upstream_id,
            revision,
            &ApiKeyAccessWrite {
                verified: true,
                key_class: details.key_class,
                key_hint: details.key_hint,
                api_key_id: details.api_key_id,
                needs_workspace: details.needs_workspace,
                capabilities: ApiKeyCapabilities {
                    inference: ApiKeyInference::SubscriptionOnly,
                    ..details.capabilities
                },
                remediation: Vec::new(),
                usage_report_state: details.usage_report_state,
                provider: details.provider,
                project_id: details.project_id,
                project_source: details.project_source,
                provider_report_state: details.provider_report_state,
                provider_report_status_metadata: details.provider_report_status_metadata,
                wif_principal: details.wif_principal,
                last_error: None,
                checked_at_unix_secs: Some(now),
                last_attempt_at_unix_secs: now,
            },
        )
        .await
}

pub(crate) async fn synchronize(
    stops: Arc<ApiKeyStops>,
    storage: Arc<dyn Storage>,
    mut changes: broadcast::Receiver<ChangeEvent>,
    cancel: CancellationToken,
) {
    // Repair missed notifications after a disconnect, including lost clears.
    let mut repair = tokio::time::interval(Duration::from_secs(30));
    repair.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut listening = true;
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                flush(&stops, storage.as_ref()).await;
                return;
            }
            _ = stops.changed() => (),
            _ = repair.tick() => {
                if !listening && let Ok(receiver) = storage.subscribe().await {
                    changes = receiver;
                    listening = true;
                }
            }
            event = changes.recv(), if listening => match event {
                Ok(event) if (event.channel == ChangeChannel::UpstreamHealth && event.payload == cc_lb_storage_api::API_KEY_STOP_NOTIFY_PAYLOAD)
                    || event.channel == ChangeChannel::Upstream
                    || event.payload == "postgres-listener-established" => (),
                Ok(_) => continue,
                Err(broadcast::error::RecvError::Lagged(_)) => (),
                Err(broadcast::error::RecvError::Closed) => listening = false,
            }
        }
        flush(&stops, storage.as_ref()).await;
        flush_subscription_only(&stops, storage.as_ref()).await;
        if let Err(error) = stops.reload().await {
            tracing::warn!(%error, "could not refresh API key exclusions");
        }
    }
}

fn delay(failures: u32) -> u64 {
    // Jitter down from each ceiling so no key waits longer than six hours.
    let ceiling = match failures {
        0 => cc_lb_storage_api::API_KEY_STOP_FIRST_PROBE_DELAY_SECS,
        1 => 1800,
        2 => 7200,
        _ => 21600,
    };
    rand::random_range(ceiling * 9 / 10..=ceiling)
}

async fn probe_due_key(
    storage: &dyn Storage,
    api: &AnthropicOrgApi,
    aead: &AeadService,
    credential_runtime: &CredentialRuntime,
    clock: &dyn Clock,
) -> StorageResult<bool> {
    let token = Uuid::new_v4();
    let Some(stop) = storage.claim_api_key_probe(token).await? else {
        return Ok(false);
    };
    let Some(record) = UpstreamStore::get_by_id(storage, stop.upstream_id)
        .await?
        .filter(|row| {
            row.enabled
                && row.deleted_at_unix_secs.is_none()
                && row.revision == stop.revision
                && !probe::wif_is_terminal(row)
        })
    else {
        storage
            .finish_api_key_probe(&stop, token, ApiKeyProbeOutcome::Superseded)
            .await?;
        return Ok(true);
    };
    if record.kind == UpstreamKind::MuseApiKey {
        return half_open::check(storage, api, aead, &record, &stop, token, clock).await;
    }
    let result = if record.credential_mode == CredentialMode::Wif {
        probe::check_wif(api, credential_runtime, &record, &stop.model).await
    } else {
        probe::check(api, aead, &record, &stop.model).await
    };
    finish_probe(storage, &stop, token, result).await?;
    Ok(true)
}

async fn finish_probe(
    storage: &dyn Storage,
    stop: &ApiKeyStop,
    token: Uuid,
    result: ProbeResult,
) -> StorageResult<()> {
    let outcome = match result {
        // Preserve the billing stop and latch the credential failure only
        // if this worker still holds the same live probe lease.
        ProbeResult::WifTerminal(_) => ApiKeyProbeOutcome::WifTerminal,
        ProbeResult::Recovered => ApiKeyProbeOutcome::Recovered,
        ProbeResult::Invalid => ApiKeyProbeOutcome::Invalid,
        ProbeResult::Billing { reset } => {
            let seconds = reset
                .and_then(|at| (at - chrono::Utc::now()).to_std().ok())
                .map(|remaining| remaining.as_secs().clamp(1, 31 * 86400))
                .unwrap_or_else(|| delay(stop.failures.saturating_add(1)));
            ApiKeyProbeOutcome::RetryAfter(seconds)
        }
        ProbeResult::Inconclusive => {
            ApiKeyProbeOutcome::RetryAfter(delay(stop.failures.saturating_add(1)))
        }
    };
    if storage.finish_api_key_probe(stop, token, outcome).await? {
        tracing::info!(upstream_id = %stop.upstream_id, ?result, ?outcome, "API key billing check completed");
    }
    Ok(())
}

pub(crate) async fn run(
    stops: Arc<ApiKeyStops>,
    storage: Arc<dyn Storage>,
    api: AnthropicOrgApi,
    aead: Arc<AeadService>,
    credential_runtime: Arc<CredentialRuntime>,
    clock: ClockHandle,
    cancel: CancellationToken,
) {
    tokio::join!(
        run_billing_checks(
            &stops,
            storage.as_ref(),
            &api,
            &aead,
            &credential_runtime,
            &*clock,
            &cancel
        ),
        wif_recheck::run(storage.as_ref(), &credential_runtime, &cancel),
    );
}

async fn run_billing_checks(
    stops: &ApiKeyStops,
    storage: &dyn Storage,
    api: &AnthropicOrgApi,
    aead: &AeadService,
    credential_runtime: &CredentialRuntime,
    clock: &dyn Clock,
    cancel: &CancellationToken,
) {
    let mut ticks = tokio::time::interval(Duration::from_secs(30));
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = ticks.tick() => (),
        }
        if !stops.has_billing_stops() {
            continue;
        }
        // Claim immediately before each bounded request. Never hold leases for queued work.
        for _ in 0..api.limits().max_concurrent_probes {
            if cancel.is_cancelled() {
                return;
            }
            match probe_due_key(storage, api, aead, credential_runtime, clock).await {
                Ok(true) => (),
                Ok(false) => break,
                Err(error) => {
                    tracing::warn!(%error, "could not process due API key billing check");
                    break;
                }
            }
        }
    }
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use cc_lb_storage_api::{
        ApiKeyStopReason, MetaStore, UpstreamCreate, UpstreamUpdate, UpstreamWifCreate,
    };
    use fake_anthropic::{AppConfig, MessageScript, ScriptedMessageResponse};
    use http::StatusCode;

    #[tokio::test]
    async fn wif_terminal_probe_persists_reconnect_without_converting_billing_to_invalid() {
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let db = cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
            .await
            .unwrap();
        db.initialize().await.unwrap();
        let record = db
            .create_wif(UpstreamWifCreate {
                id: Uuid::new_v4(),
                name: "wif-billing-recovery".into(),
                kind: UpstreamKind::OpenaiApiKey,
                base_url: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_quota_project_id: None,
                wif_config: cc_lb_domain::WifConfig::for_identity(
                    "gke-prod",
                    cc_lb_domain::WifExchangeConfig::OpenaiRfc8693 {
                        identity_provider_id: "idp_demo01".to_owned(),
                        service_account_id: "user-demo01".to_owned(),
                        subject_token_type: cc_lb_domain::OpenaiSubjectTokenType::Jwt,
                        expected_audience: "https://api.openai.com/v1".to_owned(),
                    },
                ),
            })
            .await
            .unwrap();
        assert!(
            db.record_api_key_stop(&ApiKeyStop {
                upstream_id: record.id,
                revision: record.revision,
                billing_identity_revision: record.billing_identity_revision,
                reason: ApiKeyStopReason::Billing,
                billing_kind: None,
                model: "gpt-5-mini".into(),
                generation: Uuid::new_v4(),
                failures: 0,
            })
            .await
            .unwrap()
        );

        let token = Uuid::new_v4();
        clock.advance_secs(300);
        let stale = db.claim_api_key_probe(token).await.unwrap().unwrap();
        db.update(
            record.id,
            record.revision,
            UpstreamUpdate {
                name: Some("wif-renamed".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let terminal = ProbeResult::WifTerminal("wif_reconfiguration_required");
        finish_probe(&db, &stale, token, terminal).await.unwrap();
        let updated = UpstreamStore::get_by_id(&db, record.id)
            .await
            .unwrap()
            .unwrap();
        assert!(!probe::wif_is_terminal(&updated));

        clock.advance_secs(120);
        let expired_token = Uuid::new_v4();
        let expired = db
            .claim_api_key_probe(expired_token)
            .await
            .unwrap()
            .unwrap();
        clock.advance_secs(120);
        let token = Uuid::new_v4();
        let stop = db.claim_api_key_probe(token).await.unwrap().unwrap();
        finish_probe(&db, &expired, expired_token, terminal)
            .await
            .unwrap();
        let current = UpstreamStore::get_by_id(&db, record.id)
            .await
            .unwrap()
            .unwrap();
        assert!(!probe::wif_is_terminal(&current));
        finish_probe(&db, &stop, token, terminal).await.unwrap();

        let updated = UpstreamStore::get_by_id(&db, record.id)
            .await
            .unwrap()
            .unwrap();
        assert!(probe::wif_is_terminal(&updated));
        let current_stop = &db.list_api_key_stops().await.unwrap()[0];
        assert_eq!(current_stop.reason, ApiKeyStopReason::Billing);
        assert_eq!(current_stop.generation, stop.generation);
        clock.advance_secs(86_400);
        assert!(
            db.claim_api_key_probe(Uuid::new_v4())
                .await
                .unwrap()
                .is_none()
        );

        assert!(
            db.clear_wif_credential_failure(record.id, updated.revision)
                .await
                .unwrap()
        );
        let token = Uuid::new_v4();
        let stop = db.claim_api_key_probe(token).await.unwrap().unwrap();
        finish_probe(&db, &stop, token, ProbeResult::Recovered)
            .await
            .unwrap();
        assert!(db.list_api_key_stops().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn only_due_billing_stops_probe_once_and_recover_without_client_traffic() {
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let dir = tempfile::tempdir().unwrap();
        let db = cc_lb_storage_sqlite::open_sqlite(
            &format!("sqlite://{}", dir.path().join("recovery.sqlite").display()),
            clock.clone(),
        )
        .await
        .unwrap();
        db.initialize().await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let script = MessageScript::new();
        let app = fake_anthropic::app(AppConfig {
            message_script: Some(script.clone()),
            ..Default::default()
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let api = AnthropicOrgApi::production().unwrap();
        let aead = AeadService::from_master_key([0; 32]);
        let id = Uuid::new_v4();
        let key = UpstreamStore::create(
            &db,
            UpstreamCreate {
                id,
                name: "billing-recovery".into(),
                kind: UpstreamKind::AnthropicApiKey,
                base_url: Some(origin),
                api_key_ciphertext: Some(
                    aead.encrypt(b"sk-ant-api03-TEST-recovery", id.as_bytes())
                        .unwrap(),
                ),
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: Some("workspace-test".into()),
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: None,
            },
        )
        .await
        .unwrap();
        let stops = ApiKeyStops::default();
        let runtime = CredentialRuntime::new(Arc::new(db.clone()));
        let check = || probe_due_key(&db, &api, &aead, &runtime, &*clock);
        assert!(!check().await.unwrap());
        stops.record(
            &key,
            cc_lb_control::api_key_stop::ApiKeyStopEvidence::Billing(
                cc_lb_control::anthropic_api_key::billing::BillingStopKind::CreditsExhausted,
            ),
            "claude-3-5-sonnet-20241022",
        );
        flush(&stops, &db).await;
        assert!(!check().await.unwrap());
        assert!(script.requests().is_empty());
        clock.advance_secs(300);
        script.push_response(ScriptedMessageResponse::error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "Your credit balance is too low to access the Anthropic API.",
        ));
        let (a, b) = tokio::join!(check(), check());
        assert_ne!(a.unwrap(), b.unwrap());
        assert_eq!(script.requests().len(), 1);
        assert_eq!(db.list_api_key_stops().await.unwrap()[0].failures, 1);
        clock.advance_secs(1619);
        assert!(!check().await.unwrap());
        clock.advance_secs(181);
        script.push_response(ScriptedMessageResponse::error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_error",
            "Slow down",
        ));
        assert!(check().await.unwrap());
        assert_eq!(db.list_api_key_stops().await.unwrap()[0].failures, 2);
        clock.advance_secs(7200);
        assert!(check().await.unwrap());
        stops.refresh(db.list_api_key_stops().await.unwrap());
        assert!(!stops.is_blocked(&key));
        clock.advance_secs(86_400);
        assert!(!check().await.unwrap());
        let attempts = script.requests();
        assert_eq!(attempts.len(), 3);
        for attempt in attempts {
            assert_eq!(attempt.headers["anthropic-workspace-id"], "workspace-test");
            assert_eq!(attempt.body_json["max_tokens"], 1);
        }
        server.abort();
    }
}
