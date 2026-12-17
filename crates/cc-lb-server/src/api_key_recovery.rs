//! Persist attempt-level API key rejections independently of final request logs.
//! Probes never borrow client traffic and never compete with the stop writer.
mod probe;

use std::sync::Arc;
use std::time::Duration;

use cc_lb_aead::AeadService;
use cc_lb_control::anthropic_api_key::AnthropicOrgApi;
use cc_lb_control::api_key_stops::ApiKeyStops;
use cc_lb_storage_api::{
    ApiKeyProbeOutcome, ChangeChannel, ChangeEvent, Storage, StorageResult,
    UpstreamHealthStateStore, UpstreamStore,
};
use tokio::sync::broadcast;
use tokio::time::MissedTickBehavior;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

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
) -> StorageResult<bool> {
    let token = Uuid::new_v4();
    let Some(stop) = storage.claim_api_key_probe(token).await? else {
        return Ok(false);
    };
    let Some(record) = UpstreamStore::get_by_id(storage, stop.upstream_id)
        .await?
        .filter(|row| {
            row.enabled && row.deleted_at_unix_secs.is_none() && row.revision == stop.revision
        })
    else {
        return Ok(true);
    };
    let result = probe::check(api, aead, &record, &stop.model).await;
    let outcome = match result {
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
    if storage.finish_api_key_probe(&stop, token, outcome).await? {
        tracing::info!(upstream_id = %record.id, ?result, ?outcome, "API key billing check completed");
    }
    Ok(true)
}

pub(crate) async fn run(
    stops: Arc<ApiKeyStops>,
    storage: Arc<dyn Storage>,
    api: AnthropicOrgApi,
    aead: Arc<AeadService>,
    cancel: CancellationToken,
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
            match probe_due_key(storage.as_ref(), &api, &aead).await {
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
    use cc_lb_storage_api::{ApiKeyStopReason, MetaStore, UpstreamCreate, UpstreamKind};
    use fake_anthropic::{AppConfig, MessageScript, ScriptedMessageResponse};
    use http::StatusCode;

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
        let check = || probe_due_key(&db, &api, &aead);
        assert!(!check().await.unwrap());
        stops.record(
            &key,
            ApiKeyStopReason::Billing,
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
