//! Billing recovery for Muse keys without synthetic inference.
//!
//! A valid key lifts the stop, and the next client request tests billing. If
//! that request gets another 402, the new stop starts without any failures, so
//! the count of earlier lifts is kept here to continue the backoff.

use cc_lb_aead::AeadService;
use cc_lb_clock::{Clock, unix_secs};
use cc_lb_control::anthropic_api_key::AnthropicOrgApi;
use cc_lb_control::api_key_stop::muse_half_open_meta_key;
use cc_lb_storage_api::{
    API_KEY_STOP_FIRST_PROBE_DELAY_SECS, ApiKeyProbeOutcome, ApiKeyStop, Storage, StorageError,
    StorageResult, UpstreamRecord,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::probe::{self, ProbeResult};
use super::{delay, finish_probe};

/// A stop found later than the longest recheck interval after a lift is a new
/// billing problem, not the same one.
const EPISODE_SECS: u64 = 21_600;

#[derive(Serialize, Deserialize)]
struct Lifts {
    billing_identity_revision: u64,
    count: u32,
    last_unix_secs: u64,
}

pub(super) async fn check(
    storage: &dyn Storage,
    api: &AnthropicOrgApi,
    aead: &AeadService,
    record: &UpstreamRecord,
    stop: &ApiKeyStop,
    token: Uuid,
    clock: &dyn Clock,
) -> StorageResult<bool> {
    // The wait for a scheduled recheck is part of the episode, so its age is
    // measured when the new stop was recorded, not now.
    let recorded_at = storage.api_key_stop_recorded_at(stop).await?;
    let key = muse_half_open_meta_key(record.id);
    let lifts = storage
        .get_meta_value(&key)
        .await?
        .and_then(|raw| serde_json::from_str::<Lifts>(&raw).ok())
        .filter(|lifts| {
            lifts.billing_identity_revision == record.billing_identity_revision
                && recorded_at
                    .is_some_and(|at| at.saturating_sub(lifts.last_unix_secs) <= EPISODE_SECS)
        })
        .map_or(0, |lifts| lifts.count);
    if lifts > 0 && stop.failures == 0 {
        // Storage schedules every new stop after the first delay only.
        let rest = delay(lifts).saturating_sub(API_KEY_STOP_FIRST_PROBE_DELAY_SECS);
        storage
            .finish_api_key_probe(stop, token, ApiKeyProbeOutcome::RetryAfter(rest))
            .await?;
        return Ok(true);
    }
    let result = probe::check(api, aead, record, &stop.model).await;
    if result == ProbeResult::Recovered {
        let lifts = Lifts {
            billing_identity_revision: record.billing_identity_revision,
            count: lifts.saturating_add(1),
            last_unix_secs: unix_secs(clock.now()),
        };
        let raw = serde_json::to_string(&lifts).map_err(|error| StorageError::Fatal {
            message: format!("cannot encode billing recovery state: {error}"),
        })?;
        storage.put_meta_value(&key, &raw).await?;
    }
    finish_probe(storage, stop, token, result).await?;
    Ok(true)
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Json;
    use axum::Router;
    use axum::extract::Request;
    use cc_lb_control::anthropic_api_key::billing::BillingStopKind;
    use cc_lb_control::api_key_stop::ApiKeyStopEvidence;
    use cc_lb_control::api_key_stops::ApiKeyStops;
    use cc_lb_storage_api::{
        ApiKeyInference, MetaStore, UpstreamApiKeyStore, UpstreamCreate, UpstreamHealthStateStore,
        UpstreamKind, UpstreamStore,
    };

    use super::super::{flush, flush_subscription_only, probe_due_key};
    use super::*;
    use crate::dynamic_view_builder::CredentialRuntime;

    #[tokio::test]
    async fn repeated_402_backs_off_and_recovery_never_generates() {
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let db = cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock.clone())
            .await
            .unwrap();
        db.initialize().await.unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let app = Router::new().fallback(move |request: Request| {
            let log = log.clone();
            async move {
                log.lock()
                    .unwrap()
                    .push(format!("{} {}", request.method(), request.uri()));
                Json(serde_json::json!({"object": "list", "data": []}))
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let api = AnthropicOrgApi::production().unwrap();
        let aead = AeadService::from_master_key([0; 32]);
        let id = Uuid::new_v4();
        let key = UpstreamStore::create(
            &db,
            UpstreamCreate {
                id,
                name: "muse-recovery".into(),
                kind: UpstreamKind::MuseApiKey,
                base_url: Some(origin),
                api_key_ciphertext: Some(aead.encrypt(b"LLM_1_test", id.as_bytes()).unwrap()),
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
        let runtime = CredentialRuntime::new(Arc::new(db.clone()));
        let stops = ApiKeyStops::default();
        let check = || probe_due_key(&db, &api, &aead, &runtime, &*clock);
        let reject = || {
            stops.record(
                &key,
                ApiKeyStopEvidence::Billing(BillingStopKind::MuseBillingError),
                "muse-spark-1.3",
            );
            flush(&stops, &db)
        };

        reject().await;
        assert!(!check().await.unwrap(), "no recheck before the first delay");
        clock.advance_secs(300);
        assert!(check().await.unwrap());
        assert!(db.list_api_key_stops().await.unwrap().is_empty());
        assert_eq!(calls.lock().unwrap().len(), 1);
        stops.refresh(Vec::new());

        // The trial client request got another 402.
        reject().await;
        clock.advance_secs(300);
        assert!(check().await.unwrap());
        assert_eq!(calls.lock().unwrap().len(), 1, "the second wait is longer");
        assert_eq!(db.list_api_key_stops().await.unwrap()[0].failures, 1);
        clock.advance_secs(1_800);
        assert!(check().await.unwrap());
        assert!(db.list_api_key_stops().await.unwrap().is_empty());

        assert!(
            calls
                .lock()
                .unwrap()
                .iter()
                .all(|call| call == "GET /v1/models")
        );
        assert_eq!(calls.lock().unwrap().len(), 2);

        // Waiting for a recheck must not age the episode out: the third lift
        // comes up to two hours after its stop, the fourth up to six.
        for (lifts, wait) in [(3, 7_200), (4, 21_600)] {
            stops.refresh(Vec::new());
            clock.advance_secs(3_000);
            reject().await;
            clock.advance_secs(300);
            assert!(check().await.unwrap());
            clock.advance_secs(wait);
            assert!(check().await.unwrap());
            assert!(db.list_api_key_stops().await.unwrap().is_empty());
            assert_eq!(calls.lock().unwrap().len(), lifts);
        }
        stops.refresh(Vec::new());
        reject().await;
        clock.advance_secs(300);
        assert!(check().await.unwrap());
        clock.advance_secs(7_200);
        assert!(!check().await.unwrap(), "the longest wait still applies");
        clock.advance_secs(14_400);
        assert!(check().await.unwrap());
        assert_eq!(calls.lock().unwrap().len(), 5);

        // A stop recorded later than that is a new problem.
        stops.refresh(Vec::new());
        clock.advance_secs(EPISODE_SECS + 1);
        reject().await;
        clock.advance_secs(300);
        assert!(check().await.unwrap());
        assert_eq!(calls.lock().unwrap().len(), 6, "checked without a wait");
        server.abort();
    }

    #[tokio::test]
    async fn attestation_refusal_is_stored_as_subscription_only_without_a_stop() {
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let db = cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock)
            .await
            .unwrap();
        db.initialize().await.unwrap();
        let aead = AeadService::from_master_key([0; 32]);
        let id = Uuid::new_v4();
        let key = UpstreamStore::create(
            &db,
            UpstreamCreate {
                id,
                name: "muse-pasted-key".into(),
                kind: UpstreamKind::MuseApiKey,
                base_url: None,
                api_key_ciphertext: Some(aead.encrypt(b"LLM_1_test", id.as_bytes()).unwrap()),
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: Some(cc_lb_storage_api::ApiKeyAccessWrite {
                    verified: false,
                    key_class: cc_lb_storage_api::ApiKeyClass::Unknown,
                    key_hint: "LLM_1...test".to_owned(),
                    api_key_id: None,
                    needs_workspace: false,
                    capabilities: cc_lb_storage_api::ApiKeyCapabilities::not_checked(),
                    remediation: Vec::new(),
                    usage_report_state: None,
                    provider: Some(cc_lb_storage_api::Provider::Muse),
                    project_id: None,
                    project_source: None,
                    provider_report_state: None,
                    provider_report_status_metadata: None,
                    wif_principal: None,
                    last_error: Some("not checked".to_owned()),
                    checked_at_unix_secs: None,
                    last_attempt_at_unix_secs: 0,
                }),
            },
        )
        .await
        .unwrap();
        let stops = ApiKeyStops::default();
        stops.observe_subscription_only(&key);
        flush_subscription_only(&stops, &db).await;

        let details = db.get_api_key_details(id).await.unwrap().unwrap();
        assert_eq!(
            details.capabilities.inference,
            ApiKeyInference::SubscriptionOnly
        );
        assert!(details.verified);
        assert_eq!(details.key_hint, "LLM_1...test");
        assert_eq!(details.last_error, None);
        assert!(stops.pending_subscription_only().is_empty());
        assert!(db.list_api_key_stops().await.unwrap().is_empty());
    }
}
