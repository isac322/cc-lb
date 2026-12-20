//! Consume the upgrade snapshot before the first routing view is built.
//! A request event identifies an upstream but has no credential revision. When
//! the spec changed after the event, only show the historical error in admin.

use cc_lb_control::api_key_stop::classify_recorded_billing;
use cc_lb_storage_api::{
    ApiKeyStop, ApiKeyStopReason, CredentialMode, Storage, StorageResult, UpstreamRecord,
    UpstreamRequestOutcome, UpstreamStore, WifBillingBackfill,
};
use uuid::Uuid;

pub(crate) async fn restore(storage: &dyn Storage) -> StorageResult<()> {
    for id in storage.pending_wif_billing_backfills().await? {
        let Some(record) = UpstreamStore::get_by_id(storage, id).await? else {
            continue;
        };
        let evidence = storage
            .latest_upstream_request_outcome(
                id,
                0,
                cc_lb_storage_api::UpstreamOutcomeOrder::UpgradeEvidence,
            )
            .await?
            .and_then(|event| historical_stop(&record, event));
        let candidate = evidence
            .as_ref()
            .map(
                |(stop, observed_at_unix_ms, list_event_key)| WifBillingBackfill {
                    stop,
                    observed_at_unix_ms: *observed_at_unix_ms,
                    list_event_key,
                },
            );
        storage
            .finish_wif_billing_backfill(id, record.revision, candidate)
            .await?;
    }
    Ok(())
}

fn historical_stop(
    record: &UpstreamRecord,
    event: UpstreamRequestOutcome,
) -> Option<(ApiKeyStop, u64, String)> {
    // Legacy events lack a credential ID. The migration seeds the identity
    // floor from the spec revision, so only floor 1 proves a single target.
    // Comparing proxy timestamps with the DB clock cannot prove ownership.
    if record.credential_mode != CredentialMode::Wif
        || record.deleted_at_unix_secs.is_some()
        || record.billing_identity_revision != 1
    {
        return None;
    }
    let kind = classify_recorded_billing(record.kind, &event)?;
    let stop = ApiKeyStop {
        upstream_id: record.id,
        revision: record.revision,
        billing_identity_revision: record.billing_identity_revision,
        reason: ApiKeyStopReason::Billing,
        billing_kind: Some(kind.as_str().to_owned()),
        model: event
            .model
            .filter(|model| model.len() <= 256)
            .unwrap_or_default(),
        generation: Uuid::new_v4(),
        failures: 0,
    };
    Some((stop, event.observed_at_unix_ms, event.list_event_key))
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use cc_lb_storage_api::{
        ApiKeyProbeOutcome, MetaStore, RequestEvent, RequestEventStore, UpstreamHealthStateStore,
        UpstreamKind, UpstreamUpdate, UpstreamWifCreate,
    };
    use std::sync::Arc;

    #[tokio::test]
    async fn wif_billing_upgrade_restores_only_current_refusals_and_never_replays_recovery() {
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_800_000_000));
        let db = cc_lb_storage_sqlite::open_sqlite("sqlite::memory:", clock)
            .await
            .unwrap();
        db.initialize().await.unwrap();
        let mut blocked = None;
        for scenario in ["credit", "newer-success", "uncertain", "malformed"] {
            let id = Uuid::new_v4();
            let record = db
                .create_wif(UpstreamWifCreate {
                    id,
                    name: scenario.to_owned(),
                    kind: UpstreamKind::AnthropicApiKey,
                    base_url: None,
                    warmup_enabled: false,
                    warmup_dialect_plugin: None,
                    workspace_id: None,
                    vertex: None,
                    vertex_quota_project_id: None,
                    wif_config: cc_lb_domain::WifConfig::for_identity(
                        "qa",
                        cc_lb_domain::WifExchangeConfig::AnthropicRfc7523 {
                            federation_rule_id: "fdrl_test".into(),
                            organization_id: "org_test".into(),
                            service_account_id: "svac_test".into(),
                            workspace_id: None,
                            expected_audience: "https://api.anthropic.com".into(),
                        },
                    ),
                })
                .await
                .unwrap();
            let ts = record.created_at_unix_secs;
            let event = RequestEvent {
                ts,
                ts_ms: Some(ts * 1_000),
                request_id: id.to_string(),
                event_id: Some(format!("rejection-{id}")),
                duration_ms: 700,
                upstream_id: Some(id),
                model: Some("claude-test".into()),
                status: 400,
                upstream_error_type: Some("invalid_request_error".into()),
                upstream_error_message: Some(
                    if scenario == "malformed" {
                        "Unexpected credit balance field"
                    } else {
                        "Your credit balance is too low to access the Anthropic API."
                    }
                    .into(),
                ),
                ..Default::default()
            };
            db.append_request_event(&event).await.unwrap();
            match scenario {
                "newer-success" => {
                    db.append_request_event(&RequestEvent {
                        ts: ts + 1,
                        ts_ms: Some((ts + 1) * 1_000),
                        request_id: format!("success-{id}"),
                        event_id: Some(format!("success-{id}")),
                        upstream_id: Some(id),
                        input_tokens: Some(7),
                        status: 200,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                }
                "uncertain" => {
                    UpstreamStore::update(
                        &db,
                        id,
                        record.revision,
                        UpstreamUpdate {
                            enabled: Some(false),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
                }
                "credit" => {
                    // A stream that was already running when credit ran out
                    // can finish successfully long after the refusal.
                    db.append_request_event(&RequestEvent {
                        ts,
                        ts_ms: Some(ts * 1_000 + 100),
                        duration_ms: 2_000,
                        input_tokens: Some(7),
                        request_id: format!("overlapping-success-{id}"),
                        event_id: Some(format!("overlapping-success-{id}")),
                        upstream_id: Some(id),
                        status: 200,
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                    blocked = Some(id);
                }
                _ => {}
            }
        }
        sqlx::query("UPDATE upstream_spec_v1 SET billing_identity_revision = spec_revision WHERE spec_revision <> 1")
            .execute(db.pool()).await.unwrap();
        // The live identity trigger already exists in this fixture. Reproduce
        // the migration snapshot, which precedes installation of that trigger.
        sqlx::query("INSERT INTO upstream_wif_billing_history_v1 (upstream_id, backfill_identity_revision)
            SELECT id, billing_identity_revision FROM upstream_spec_v1 WHERE TRUE
            ON CONFLICT(upstream_id) DO UPDATE SET backfill_identity_revision = excluded.backfill_identity_revision,
                                                    ignore_through_unix_secs = 0")
            .execute(db.pool()).await.unwrap();
        restore(&db).await.unwrap();
        assert!(db.pending_wif_billing_backfills().await.unwrap().is_empty());
        let stops = db.list_api_key_stops().await.unwrap();
        assert_eq!(stops.len(), 1);
        let stop = &stops[0];
        assert_eq!(Some(stop.upstream_id), blocked);
        assert_eq!(stop.billing_kind.as_deref(), Some("credits_exhausted"));
        assert_eq!(stop.model, "claude-test");
        db.expedite_api_key_probe(stop.upstream_id, stop.revision)
            .await
            .unwrap();
        let lease = Uuid::new_v4();
        let claimed = db.claim_api_key_probe(lease).await.unwrap().unwrap();
        assert!(
            db.finish_api_key_probe(&claimed, lease, ApiKeyProbeOutcome::Recovered)
                .await
                .unwrap()
        );
        restore(&db).await.unwrap();
        assert!(db.list_api_key_stops().await.unwrap().is_empty());
    }
}
