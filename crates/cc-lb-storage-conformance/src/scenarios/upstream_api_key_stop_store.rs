//! Replicated stop conformance for stored API keys and WIF upstreams.
//! Every scenario runs unchanged against SQLite and Postgres and needs no clock control:
//! `RetryAfter(0)` and `expedite_api_key_probe` make a stop due "now".

use std::sync::Arc;

use anyhow::{Result, ensure};
use cc_lb_domain::{WifExchangeConfig, WifSubjectSource};
use cc_lb_storage_api::upstream::{UpstreamStatusUpdate, WIF_RECONFIGURATION_REQUIRED};
use cc_lb_storage_api::{
    ApiKeyProbeOutcome, ApiKeyStop, ApiKeyStopReason, RequestEvent, RequestEventStore,
    UpstreamApiKeyStore, UpstreamCreate, UpstreamHealthStateStore, UpstreamKind, UpstreamRecord,
    UpstreamStore, UpstreamUpdate, UpstreamWifCreate, WifBillingBackfill, WifConfig,
};
use uuid::Uuid;

use crate::harness::{ConformanceBackend, with_conformance_fixture};

pub async fn run_all<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    record_is_fenced_idempotent_and_invalid_dominates(Arc::clone(&backend)).await?;
    secret_rotation_clears_and_cosmetic_edit_retains(Arc::clone(&backend)).await?;
    vertex_auth_rejection_follows_the_target(Arc::clone(&backend)).await?;
    disabled_upstream_keeps_stop_but_skips_probes(Arc::clone(&backend)).await?;
    probe_claim_is_exclusive_and_outcomes_are_fenced(Arc::clone(&backend)).await?;
    probe_outcomes_reschedule_recover_and_invalidate(Arc::clone(&backend)).await?;
    expedite_and_clear_invalid_are_guarded(Arc::clone(&backend)).await?;
    wif_billing_stop_follows_identity(Arc::clone(&backend)).await?;
    wif_backfill_is_one_shot_and_identity_fenced(Arc::clone(&backend)).await?;
    wif_terminal_auth_suspends_automated_requests(Arc::clone(&backend)).await?;
    wif_delegated_exchange_restores_only_the_claimed_credential(Arc::clone(&backend)).await?;
    stops_survive_restart(backend).await
}

macro_rules! scenario {
    ($name:ident, $body:expr) => {
        pub async fn $name<B>(backend: Arc<B>) -> Result<()>
        where
            B: ConformanceBackend,
        {
            with_conformance_fixture(backend, $body).await
        }
    };
}

scenario!(
    record_is_fenced_idempotent_and_invalid_dominates,
    |storage| async move {
        let store = storage.as_ref();
        let upstream = create_api_key_upstream(store, "stop-record").await?;

        let stale = stop(&upstream, ApiKeyStopReason::Billing);
        let stale = ApiKeyStop {
            revision: upstream.revision + 1,
            ..stale
        };
        ensure!(
            !store.record_api_key_stop(&stale).await?,
            "a stop for another spec revision must be rejected"
        );
        ensure!(store.list_api_key_stops().await?.is_empty());

        let billing = stop(&upstream, ApiKeyStopReason::Billing);
        ensure!(store.record_api_key_stop(&billing).await?);
        ensure!(
            !store.record_api_key_stop(&billing).await?,
            "a duplicate generation is idempotent"
        );
        let other_billing = stop(&upstream, ApiKeyStopReason::Billing);
        ensure!(
            !store.record_api_key_stop(&other_billing).await?,
            "a concurrent billing report keeps the first stop and its schedule"
        );
        ensure!(store.list_api_key_stops().await? == vec![billing.clone()]);
        ensure!(
            store.claim_api_key_probe(Uuid::new_v4()).await?.is_none(),
            "a fresh billing stop is not due before its first probe delay"
        );

        let invalid = stop(&upstream, ApiKeyStopReason::Invalid);
        ensure!(
            store.record_api_key_stop(&invalid).await?,
            "invalid upgrades billing"
        );
        ensure!(store.list_api_key_stops().await? == vec![invalid.clone()]);
        ensure!(
            !store
                .record_api_key_stop(&stop(&upstream, ApiKeyStopReason::Billing))
                .await?,
            "invalid dominates a later billing report"
        );
        ensure!(store.list_api_key_stops().await? == vec![invalid]);
        ensure!(
            !store
                .record_api_key_stop(&ApiKeyStop {
                    upstream_id: Uuid::new_v4(),
                    ..stop(&upstream, ApiKeyStopReason::Invalid)
                })
                .await?,
            "an unknown upstream cannot hold a stop"
        );
        Ok(())
    }
);

scenario!(
    secret_rotation_clears_and_cosmetic_edit_retains,
    |storage| async move {
        let store = storage.as_ref();
        let upstream = create_api_key_upstream(store, "stop-rotation").await?;
        let invalid = stop(&upstream, ApiKeyStopReason::Invalid);
        ensure!(store.record_api_key_stop(&invalid).await?);

        let renamed = UpstreamStore::update(
            store,
            upstream.id,
            upstream.revision,
            UpstreamUpdate {
                name: Some("stop-rotation-renamed".to_owned()),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
        ensure!(renamed.revision > upstream.revision);
        ensure!(
            store.list_api_key_stops().await?
                == vec![ApiKeyStop {
                    revision: renamed.revision,
                    ..invalid.clone()
                }],
            "a cosmetic edit keeps the stop and reports the current revision"
        );
        ensure!(
            !store
                .clear_invalid_api_key_stop(upstream.id, upstream.revision, invalid.generation)
                .await?,
            "a recheck against the pre-edit revision is fenced"
        );

        let rotated = UpstreamStore::update(
            store,
            upstream.id,
            renamed.revision,
            UpstreamUpdate {
                api_key_ciphertext: Some(vec![9, 9, 9]),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
        ensure!(
            store.list_api_key_stops().await?.is_empty(),
            "replacing the secret clears the stop"
        );
        ensure!(
            !store
                .record_api_key_stop(&stop(&renamed, ApiKeyStopReason::Billing))
                .await?,
            "a failure observed with the old secret cannot stop the new one"
        );
        ensure!(
            store
                .record_api_key_stop(&stop(&rotated, ApiKeyStopReason::Billing))
                .await?
        );
        Ok(())
    }
);

scenario!(
    vertex_auth_rejection_follows_the_target,
    |storage| async move {
        use cc_lb_storage_api::{VertexApiVersion, VertexTarget, VertexUpstreamConfig};
        let store = storage.as_ref();
        let mut config = VertexUpstreamConfig {
            target: VertexTarget::Express,
            api_version: VertexApiVersion::V1,
            fallback_locations: Vec::new(),
        };
        let mut key = UpstreamStore::create(
            store,
            UpstreamCreate {
                kind: UpstreamKind::VertexApiKey,
                vertex: Some(config.clone()),
                ..api_key_create("vertex-rejected")
            },
        )
        .await?;
        let update = |config| UpstreamUpdate {
            vertex: Some(Some(config)),
            ..Default::default()
        };
        ensure!(
            store
                .record_api_key_stop(&stop(&key, ApiKeyStopReason::Invalid))
                .await?
        );
        key = UpstreamStore::update(store, key.id, key.revision, update(config.clone())).await?;
        ensure!(store.list_api_key_stops().await?.len() == 1);
        config.api_version = VertexApiVersion::V1Beta1;
        let version = update(config.clone());
        config.target = VertexTarget::Regional {
            project_id: "vertex-test-project".into(),
            location: "us-central1".into(),
        };
        for edit in [
            version,
            update(config.clone()),
            UpstreamUpdate {
                base_url: Some(Some("https://vertex.example.test/".parse()?)),
                ..Default::default()
            },
        ] {
            let prior = stop(&key, ApiKeyStopReason::Invalid);
            key = UpstreamStore::update(store, key.id, key.revision, edit).await?;
            ensure!(
                store.list_api_key_stops().await?.is_empty(),
                "old target rejection survived"
            );
            ensure!(!store.record_api_key_stop(&prior).await?);
            ensure!(
                store
                    .record_api_key_stop(&stop(&key, ApiKeyStopReason::Invalid))
                    .await?
            );
        }
        let invalid = store.list_api_key_stops().await?.pop().unwrap();
        ensure!(
            store
                .clear_invalid_api_key_stop(key.id, key.revision, invalid.generation)
                .await?
        );
        ensure!(
            store
                .record_api_key_stop(&stop(&key, ApiKeyStopReason::Billing))
                .await?
        );
        let changed = UpstreamStore::update(
            store,
            key.id,
            key.revision,
            UpstreamUpdate {
                base_url: Some(None),
                ..Default::default()
            },
        )
        .await?;
        let retained = store.list_api_key_stops().await?;
        ensure!(retained.len() == 1 && retained[0].revision == changed.revision);
        ensure!(retained[0].reason == ApiKeyStopReason::Billing);
        Ok(())
    }
);

scenario!(wif_billing_stop_follows_identity, |storage| async move {
    let store = storage.as_ref();
    let upstream = create_wif_upstream(store, "wif-stop-identity").await?;
    let stop_before = ApiKeyStop {
        billing_kind: Some("credits_exhausted".into()),
        ..stop(&upstream, ApiKeyStopReason::Billing)
    };
    ensure!(
        !store
            .record_api_key_stop(&ApiKeyStop {
                revision: upstream.revision + 1,
                ..stop_before.clone()
            })
            .await?
    );
    ensure!(
        !store
            .record_api_key_stop(&stop(&upstream, ApiKeyStopReason::Invalid))
            .await?
    );

    let renamed = UpstreamStore::update(
        store,
        upstream.id,
        upstream.revision,
        UpstreamUpdate {
            name: Some("wif-stop-identity-renamed".to_owned()),
            ..Default::default()
        },
    )
    .await?;
    let disabled = set_enabled(store, &renamed, false).await?;
    ensure!(
        store.record_api_key_stop(&stop_before).await?,
        "an in-flight failure at the same billing identity survives a rename and disable"
    );
    let paused = store
        .wif_billing_state(upstream.id, disabled.revision)
        .await?
        .unwrap();
    ensure!(
        store
            .wif_billing_state(upstream.id, upstream.revision)
            .await?
            == Some(paused.clone()),
        "a diagnostic read from before a rename or disable follows the same billing identity"
    );
    ensure!(paused.kind.as_deref() == Some("credits_exhausted"));
    ensure!(paused.observed_at_unix_secs > 0);
    ensure!(paused.last_probe_at_unix_secs.is_none() && paused.next_probe_at_unix_secs.is_none());
    ensure!(store.list_api_key_stops().await?.is_empty());
    ensure!(store.claim_api_key_probe(Uuid::new_v4()).await?.is_none());
    ensure!(
        !store
            .record_api_key_stop(&stop(&disabled, ApiKeyStopReason::Billing))
            .await?
    );

    let enabled = set_enabled(store, &disabled, true).await?;
    let scheduled = store
        .wif_billing_state(upstream.id, enabled.revision)
        .await?
        .unwrap();
    ensure!(scheduled.observed_at_unix_secs == paused.observed_at_unix_secs);
    ensure!(
        scheduled.last_probe_at_unix_secs.is_none() && scheduled.next_probe_at_unix_secs.is_some()
    );
    ensure!(
        store
            .expedite_api_key_probe(upstream.id, enabled.revision)
            .await?
    );
    let lease = Uuid::new_v4();
    let claimed = require_claim(store, lease).await?;
    ensure!(claimed.revision == enabled.revision && claimed.generation == stop_before.generation);
    ensure!(claimed.billing_kind == paused.kind);
    ensure!(
        !store
            .finish_api_key_probe(&claimed, lease, ApiKeyProbeOutcome::Invalid)
            .await?
    );
    ensure!(
        store
            .finish_api_key_probe(&claimed, lease, ApiKeyProbeOutcome::RetryAfter(600))
            .await?
    );
    let retried = store
        .wif_billing_state(upstream.id, enabled.revision)
        .await?
        .unwrap();
    let last = retried.last_probe_at_unix_secs.unwrap();
    ensure!(last >= scheduled.observed_at_unix_secs);
    ensure!(retried.next_probe_at_unix_secs == Some(last + 600));
    ensure!(retried.observed_at_unix_secs == scheduled.observed_at_unix_secs);
    ensure!(
        store
            .expedite_api_key_probe(upstream.id, enabled.revision)
            .await?
    );
    let lease = Uuid::new_v4();
    let claimed = require_claim(store, lease).await?;

    let rotated = store
        .set_wif_credential(
            upstream.id,
            enabled.revision,
            wif_config_for_account("replacement", "svac_replacement"),
        )
        .await?;
    ensure!(store.list_api_key_stops().await?.is_empty());
    ensure!(
        store
            .wif_billing_state(upstream.id, rotated.revision)
            .await?
            .is_none()
    );
    ensure!(!store.record_api_key_stop(&claimed).await?);
    ensure!(
        !store
            .finish_api_key_probe(&claimed, lease, ApiKeyProbeOutcome::Recovered)
            .await?
    );
    let restored = store
        .set_wif_credential(upstream.id, rotated.revision, wif_config("original"))
        .await?;
    ensure!(
        !store.record_api_key_stop(&stop_before).await?,
        "returning to the original billing account must not accept observations from its first tenure"
    );
    ensure!(
        store
            .record_api_key_stop(&stop(&restored, ApiKeyStopReason::Billing))
            .await?
    );
    ensure!(
        store
            .wif_billing_state(upstream.id, upstream.revision)
            .await?
            .is_none(),
        "an older billing identity does not read the currently active stop"
    );

    let moved = UpstreamStore::update(
        store,
        restored.id,
        restored.revision,
        UpstreamUpdate {
            base_url: Some(Some("https://replacement.example.test".parse()?)),
            ..Default::default()
        },
    )
    .await?;
    ensure!(
        store
            .wif_billing_state(moved.id, moved.revision)
            .await?
            .is_none()
    );
    ensure!(store.list_api_key_stops().await?.is_empty());
    Ok(())
});

pub async fn wif_backfill_is_one_shot_and_identity_fenced<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    let db = Arc::clone(&backend);
    with_conformance_fixture(backend, move |storage| async move {
        let store = storage.as_ref();
        let paused = create_wif_upstream(store, "backfill-paused").await?;
        let paused = set_enabled(store, &paused, false).await?;
        let recovered = create_wif_upstream(store, "backfill-recovered").await?;
        let moved = create_wif_upstream(store, "backfill-moved").await?;
        let unproven = create_wif_upstream(store, "backfill-unproven").await?;
        let order_cases = [
            // Candidate refusal starts at +100ms and finishes at +300ms.
            (create_wif_upstream(store, "backfill-earlier-tie").await?, 100, 200, "a", 200, true),
            (create_wif_upstream(store, "backfill-later-tie").await?, 100, 200, "z", 200, true),
            (create_wif_upstream(store, "backfill-fast-success").await?, 150, 50, "z", 200, true),
            (create_wif_upstream(store, "backfill-slow-success").await?, 50, 350, "a", 200, true),
            (create_wif_upstream(store, "backfill-stream").await?, 150, 2_000, "z", 200, true),
            (create_wif_upstream(store, "backfill-boundary").await?, 300, 200, "z", 200, true),
            (create_wif_upstream(store, "backfill-after").await?, 301, 10, "a", 200, false),
            (create_wif_upstream(store, "backfill-unmetered").await?, 301, 10, "free", 200, true),
            (create_wif_upstream(store, "backfill-later-second").await?, 1_000, 10, "a", 429, false),
        ];
        ensure!(
            store.pending_wif_billing_backfills().await?.is_empty(),
            "post-migration WIF upstreams are not automatically queued"
        );

        // Stage the rows the upgrade migration would have captured for legacy upstreams.
        let snapshotted = db
            .execute_raw_sql(
                store,
                "INSERT INTO upstream_wif_billing_history_v1 (upstream_id, backfill_identity_revision)
                 SELECT id, billing_identity_revision FROM upstream_spec_v1
                  WHERE name LIKE 'backfill-%'",
            )
            .await?;
        ensure!(snapshotted == 4 + order_cases.len() as u64);
        ensure!(store.pending_wif_billing_backfills().await?.contains(&paused.id));

        let history_stop = ApiKeyStop {
            billing_kind: Some("spend_limit".into()),
            ..stop(&paused, ApiKeyStopReason::Billing)
        };
        let observed = 1_600_000_000;
        let stale = ApiKeyStop {
            revision: paused.billing_identity_revision - 1,
            ..history_stop.clone()
        };
        store
            .finish_wif_billing_backfill(paused.id, stale.revision, fixture_backfill(&stale, observed))
            .await?;
        ensure!(store.pending_wif_billing_backfills().await?.contains(&paused.id));
        ensure!(store.wif_billing_state(paused.id, paused.revision).await?.is_none());

        let renamed = UpstreamStore::update(
            store,
            paused.id,
            paused.revision,
            UpstreamUpdate {
                name: Some("backfill-paused-renamed".into()),
                ..Default::default()
            },
        )
        .await?;
        let candidate = fixture_backfill(&history_stop, observed);
        let (first, second) = tokio::join!(
            store.finish_wif_billing_backfill(paused.id, paused.revision, candidate),
            store.finish_wif_billing_backfill(paused.id, paused.revision, candidate),
        );
        first?;
        second?;
        let parked = store.wif_billing_state(paused.id, renamed.revision).await?.unwrap();
        ensure!(parked.observed_at_unix_secs == observed && parked.kind == history_stop.billing_kind);
        ensure!(parked.next_probe_at_unix_secs.is_none());

        // A billing failure arrived and recovered independently of a worker that had already
        // picked up this migration candidate. Finishing the queued backfill must not undo recovery.
        ensure!(store.pending_wif_billing_backfills().await?.contains(&recovered.id));
        let fresh = stop(&recovered, ApiKeyStopReason::Billing);
        ensure!(store.record_api_key_stop(&fresh).await?);
        ensure!(store.expedite_api_key_probe(recovered.id, recovered.revision).await?);
        let lease = Uuid::new_v4();
        let probed = require_claim(store, lease).await?;
        ensure!(store.finish_api_key_probe(&probed, lease, ApiKeyProbeOutcome::Recovered).await?);
        let cutoff = store.wif_billing_history_since(recovered.id).await?;
        ensure!(cutoff >= observed);
        store
            .finish_wif_billing_backfill(recovered.id, recovered.revision, fixture_backfill(&fresh, cutoff + 1))
            .await?;
        ensure!(store.wif_billing_state(recovered.id, recovered.revision).await?.is_none());

        let moved = UpstreamStore::update(
            store,
            moved.id,
            moved.revision,
            UpstreamUpdate {
                base_url: Some(Some("https://new-billing-target.example.test/".parse()?)),
                ..Default::default()
            },
        )
        .await?;
        let old_target = stop(&moved, ApiKeyStopReason::Billing);
        let cutoff = store.wif_billing_history_since(moved.id).await?;
        ensure!(cutoff >= observed);
        store
            .finish_wif_billing_backfill(moved.id, moved.revision, fixture_backfill(&old_target, cutoff + 1))
            .await?;
        ensure!(store.wif_billing_state(moved.id, moved.revision).await?.is_none());

        store
            .finish_wif_billing_backfill(unproven.id, unproven.revision, None)
            .await?;
        let evidence = stop(&unproven, ApiKeyStopReason::Billing);
        store
            .finish_wif_billing_backfill(unproven.id, unproven.revision, fixture_backfill(&evidence, observed))
            .await?;
        ensure!(store.wif_billing_state(unproven.id, unproven.revision).await?.is_none());

        for (target, competing_offset_ms, duration, competing_key, status, should_stop) in order_cases {
            let event = |offset_ms, duration_ms, key: &str, status| {
                let ts_ms = observed * 1_000 + offset_ms;
                let request_id = format!("{key}-{}", target.id);
                RequestEvent {
                    ts: ts_ms / 1_000,
                    ts_ms: Some(ts_ms),
                    request_id: request_id.clone(),
                    event_id: Some(request_id),
                    duration_ms,
                    input_tokens: (status == 200 && key != "free").then_some(3),
                    upstream_id: Some(target.id),
                    upstream_name: Some(target.name.clone()),
                    model: Some("model-a".into()),
                    status,
                    ..Default::default()
                }
            };
            store.append_request_event(&event(100, 200, "m", 400)).await?;
            let latest = store.latest_upstream_request_outcome(target.id, 0, cc_lb_storage_api::UpstreamOutcomeOrder::UpgradeEvidence).await?.unwrap();
            // A success with the same completion millisecond cannot prove
            // recovery, even when its request ID happens to sort later.
            store.append_request_event(&event(competing_offset_ms, duration, competing_key, status)).await?;
            let winner = store.latest_upstream_request_outcome(target.id, 0, cc_lb_storage_api::UpstreamOutcomeOrder::UpgradeEvidence).await?.unwrap();
            ensure!((winner.status == 400) == should_stop);
            let historical = stop(&target, ApiKeyStopReason::Billing);
            let candidate = WifBillingBackfill {
                stop: &historical,
                observed_at_unix_ms: latest.observed_at_unix_ms,
                list_event_key: &latest.list_event_key,
            };
            store
                .finish_wif_billing_backfill(target.id, target.revision, Some(candidate))
                .await?;
            ensure!(
                store.wif_billing_state(target.id, target.revision).await?.is_some() == should_stop,
                "wrong backfill decision for {}",
                target.name,
            );
        }
        ensure!(store.pending_wif_billing_backfills().await?.is_empty());
        Ok(())
    })
    .await
}

fn fixture_backfill(
    stop: &ApiKeyStop,
    observed_at_unix_secs: u64,
) -> Option<WifBillingBackfill<'_>> {
    Some(WifBillingBackfill {
        stop,
        observed_at_unix_ms: observed_at_unix_secs * 1_000,
        list_event_key: "fixture-event",
    })
}

scenario!(
    wif_terminal_auth_suspends_automated_requests,
    |storage| async move {
        let store = storage.as_ref();
        let mut upstream = create_wif_upstream(store, "wif-stop-auth").await?;
        let id = upstream.id;
        let terminal_status = |expected_spec_revision| UpstreamStatusUpdate {
            expected_spec_revision,
            last_apply_error: Some(Some(WIF_RECONFIGURATION_REQUIRED.to_owned())),
            ..Default::default()
        };
        let now = 1_900_000_000;
        let poll_count = |id| store.list_api_key_usage_poll_candidates(now, Some(id), 1);

        ensure!(poll_count(id).await?.len() == 1);
        ensure!(
            store
                .record_api_key_stop(&stop(&upstream, ApiKeyStopReason::Billing))
                .await?
        );
        ensure!(store.expedite_api_key_probe(id, upstream.revision).await?);
        let suspended_lease = Uuid::new_v4();
        let suspended_probe = require_claim(store, suspended_lease).await?;
        ensure!(store.set_status(id, terminal_status(None)).await.is_err());
        ensure!(
            store
                .set_status(id, terminal_status(Some(upstream.revision + 1)))
                .await
                .is_err()
        );
        ensure!(
            !store
                .finish_api_key_probe(
                    &suspended_probe,
                    Uuid::new_v4(),
                    ApiKeyProbeOutcome::WifTerminal
                )
                .await?,
            "a losing prober cannot latch terminal status"
        );
        ensure!(
            store
                .finish_api_key_probe(
                    &suspended_probe,
                    suspended_lease,
                    ApiKeyProbeOutcome::WifTerminal
                )
                .await?
        );
        let latched = UpstreamStore::get_by_id(store, id).await?.unwrap();
        ensure!(latched.revision == upstream.revision + 1);
        ensure!(
            !store
                .finish_api_key_probe(
                    &suspended_probe,
                    suspended_lease,
                    ApiKeyProbeOutcome::Recovered
                )
                .await?,
            "a successful old probe cannot clear the stop after terminal auth is latched"
        );
        ensure!(
            !store
                .clear_wif_credential_failure(id, upstream.revision)
                .await?
        );
        ensure!(store.claim_api_key_probe(Uuid::new_v4()).await?.is_none());
        ensure!(poll_count(id).await?.is_empty());
        ensure!(
            !store
                .claim_api_key_usage_poll(id, latched.revision, Uuid::new_v4(), now + 5, "", now)
                .await?
        );

        store
            .set_last_apply_error(id, Some("invalid_grant".to_owned()))
            .await?;
        store.set_last_apply_error(id, None).await?;
        upstream = store
            .set_wif_credential(id, latched.revision, wif_config("original"))
            .await?;
        ensure!(upstream.last_apply_error.as_deref() == Some(WIF_RECONFIGURATION_REQUIRED));
        let suspended = store
            .wif_billing_state(id, upstream.revision)
            .await?
            .unwrap();
        ensure!(suspended.last_probe_at_unix_secs.is_some());
        ensure!(suspended.next_probe_at_unix_secs.is_none());

        let disabled = set_enabled(store, &upstream, false).await?;
        ensure!(
            store
                .clear_wif_credential_failure(id, disabled.revision)
                .await?
        );
        let restored = UpstreamStore::get_by_id(store, id).await?.unwrap();
        ensure!(restored.revision == disabled.revision + 1 && restored.last_apply_error.is_none());
        ensure!(!restored.enabled);
        ensure!(
            store.wif_billing_state(id, restored.revision).await? == Some(suspended),
            "verified recheck clears terminal auth without changing the paused billing stop"
        );
        ensure!(store.claim_api_key_probe(Uuid::new_v4()).await?.is_none());
        ensure!(poll_count(id).await?.is_empty());
        upstream = set_enabled(store, &restored, true).await?;
        let previous_revision = upstream.revision;
        ensure!(
            store
                .clear_wif_credential_failure(id, previous_revision)
                .await?
        );
        upstream = UpstreamStore::get_by_id(store, id).await?.unwrap();
        ensure!(upstream.revision == previous_revision + 1);
        ensure!(
            store
                .set_status(id, terminal_status(Some(restored.revision)))
                .await
                .is_err()
        );
        ensure!(poll_count(id).await?.len() == 1);

        let lease = Uuid::new_v4();
        let claimed = require_claim(store, lease).await?;
        ensure!(claimed.revision == upstream.revision);
        ensure!(
            store
                .finish_api_key_probe(&claimed, lease, ApiKeyProbeOutcome::Recovered)
                .await?
        );
        ensure!(
            store
                .wif_billing_state(id, upstream.revision)
                .await?
                .is_none()
        );

        store
            .set_status(id, terminal_status(Some(upstream.revision)))
            .await?;
        let replacement = store
            .set_wif_credential(id, upstream.revision + 1, wif_config("replacement"))
            .await?;
        ensure!(replacement.last_apply_error.is_none());
        ensure!(poll_count(id).await?.len() == 1);
        Ok(())
    }
);

scenario!(
    wif_delegated_exchange_restores_only_the_claimed_credential,
    |storage| async move {
        use cc_lb_storage_api::{WifRecheckOutcome, WifRecheckState, WifRecheckStore};
        let store = storage.as_ref();
        let record = create_wif_upstream(store, "wif-delegated").await?;
        let id = record.id;
        let first = store
            .enqueue_wif_recheck(id, record.revision, "operator")
            .await?;
        ensure!(
            store
                .enqueue_wif_recheck(id, record.revision, "operator")
                .await?
                == first
        );
        let lease = store.claim_wif_recheck(Uuid::new_v4()).await?.unwrap();
        ensure!(lease.recheck_id == first);
        ensure!(store.claim_wif_recheck(Uuid::new_v4()).await?.is_none());
        ensure!(
            store
                .finish_wif_recheck(lease, WifRecheckOutcome::Terminal)
                .await?
        );
        let blocked = UpstreamStore::get_by_id(store, id).await?.unwrap();
        ensure!(blocked.last_apply_error.as_deref() == Some(WIF_RECONFIGURATION_REQUIRED));
        ensure!(
            store.get_wif_recheck(id, None).await?.unwrap().status == WifRecheckState::Rejected
        );
        store
            .enqueue_wif_recheck(id, blocked.revision, "operator")
            .await?;
        let stale = store.claim_wif_recheck(Uuid::new_v4()).await?.unwrap();
        let newer = set_enabled(store, &blocked, false).await?;
        store
            .finish_wif_recheck(stale, WifRecheckOutcome::Exchanged)
            .await?;
        ensure!(
            store.get_wif_recheck(id, None).await?.unwrap().status == WifRecheckState::Superseded
        );
        ensure!(
            UpstreamStore::get_by_id(store, id)
                .await?
                .unwrap()
                .last_apply_error
                == blocked.last_apply_error
        );
        let latest = store
            .enqueue_wif_recheck(id, newer.revision, "operator")
            .await?;
        let fresh = store.claim_wif_recheck(Uuid::new_v4()).await?.unwrap();
        ensure!(
            store
                .finish_wif_recheck(fresh, WifRecheckOutcome::Exchanged)
                .await?
        );
        let status = store.get_wif_recheck(id, None).await?.unwrap();
        ensure!(
            store
                .get_wif_recheck(id, Some(stale.recheck_id))
                .await?
                .unwrap()
                .status
                == WifRecheckState::Superseded
        );
        ensure!(
            store
                .get_wif_recheck(Uuid::new_v4(), Some(latest))
                .await?
                .is_none()
        );
        ensure!(status.recheck_id == latest && status.status == WifRecheckState::Ok);
        let restored = UpstreamStore::get_by_id(store, id).await?.unwrap();
        ensure!(!restored.enabled && restored.last_apply_error.is_none());
        Ok(())
    }
);

scenario!(
    disabled_upstream_keeps_stop_but_skips_probes,
    |storage| async move {
        let store = storage.as_ref();
        let upstream = create_api_key_upstream(store, "stop-disabled").await?;
        let billing = stop(&upstream, ApiKeyStopReason::Billing);
        let disabled = set_enabled(store, &upstream, false).await?;
        ensure!(store.record_api_key_stop(&billing).await?);
        ensure!(
            store
                .expedite_api_key_probe(upstream.id, disabled.revision)
                .await?
        );
        ensure!(
            store.list_api_key_stops().await?.is_empty(),
            "disabled upstreams are not listed"
        );
        ensure!(
            store.claim_api_key_probe(Uuid::new_v4()).await?.is_none(),
            "disabled upstreams are never probed"
        );
        ensure!(
            !store
                .record_api_key_stop(&stop(&disabled, ApiKeyStopReason::Invalid))
                .await?,
            "a disabled upstream accepts no new invalid stop"
        );

        let enabled = set_enabled(store, &disabled, true).await?;
        let listed = store.list_api_key_stops().await?;
        ensure!(
            listed
                == vec![ApiKeyStop {
                    revision: enabled.revision,
                    ..billing.clone()
                }],
            "re-enabling restores the retained stop: {listed:?}"
        );
        let claimed = store.claim_api_key_probe(Uuid::new_v4()).await?;
        ensure!(
            claimed.as_ref().map(|stop| stop.generation) == Some(billing.generation),
            "the retained due stop is probed after re-enable"
        );
        Ok(())
    }
);

scenario!(
    probe_claim_is_exclusive_and_outcomes_are_fenced,
    |storage| async move {
        let store = storage.as_ref();
        let upstream = create_api_key_upstream(store, "stop-claim").await?;
        let billing = stop(&upstream, ApiKeyStopReason::Billing);
        ensure!(store.record_api_key_stop(&billing).await?);
        ensure!(
            store
                .expedite_api_key_probe(upstream.id, upstream.revision)
                .await?
        );

        let (token_a, token_b) = (Uuid::new_v4(), Uuid::new_v4());
        let (first, second) = tokio::join!(
            store.claim_api_key_probe(token_a),
            store.claim_api_key_probe(token_b)
        );
        let (claimed, token) = match (first?, second?) {
            (Some(claimed), None) => (claimed, token_a),
            (None, Some(claimed)) => (claimed, token_b),
            other => anyhow::bail!("exactly one claimer must win: {other:?}"),
        };
        ensure!(
            claimed == billing,
            "claim returns the stop at its current revision"
        );
        ensure!(
            store
                .expedite_api_key_probe(upstream.id, upstream.revision)
                .await?,
            "expedite still reports the billing stop"
        );
        ensure!(
            store.claim_api_key_probe(Uuid::new_v4()).await?.is_none(),
            "expedite must not override an active lease"
        );

        let wrong_token = store
            .finish_api_key_probe(&claimed, Uuid::new_v4(), ApiKeyProbeOutcome::Recovered)
            .await?;
        ensure!(!wrong_token, "another token cannot finish the probe");
        let wrong_generation = ApiKeyStop {
            generation: Uuid::new_v4(),
            ..claimed.clone()
        };
        ensure!(
            !store
                .finish_api_key_probe(&wrong_generation, token, ApiKeyProbeOutcome::Recovered)
                .await?,
            "an outcome for another stop generation is fenced"
        );

        let renamed = UpstreamStore::update(
            store,
            upstream.id,
            upstream.revision,
            UpstreamUpdate {
                name: Some("stop-claim-renamed".to_owned()),
                ..UpstreamUpdate::default()
            },
        )
        .await?;
        ensure!(
            !store
                .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::Recovered)
                .await?,
            "an outcome probed against an older spec revision is fenced"
        );
        let listed = store.list_api_key_stops().await?;
        ensure!(
            listed.len() == 1 && listed[0].revision == renamed.revision,
            "fenced outcomes leave the stop in place: {listed:?}"
        );
        let current_token = Uuid::new_v4();
        let current = require_claim(store, current_token).await?;
        ensure!(
            current == listed[0],
            "stale finish releases the lease without changing the stop"
        );
        ensure!(
            !store
                .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::Superseded)
                .await?,
            "an old token cannot release the next probe's lease"
        );
        ensure!(
            !store
                .finish_api_key_probe(
                    &wrong_generation,
                    current_token,
                    ApiKeyProbeOutcome::Superseded
                )
                .await?,
            "the original stop generation must also match"
        );
        ensure!(store.claim_api_key_probe(Uuid::new_v4()).await?.is_none());
        ensure!(
            store
                .finish_api_key_probe(&current, current_token, ApiKeyProbeOutcome::Superseded)
                .await?
        );
        ensure!(require_claim(store, Uuid::new_v4()).await? == current);
        Ok(())
    }
);

scenario!(
    probe_outcomes_reschedule_recover_and_invalidate,
    |storage| async move {
        let store = storage.as_ref();
        let upstream = create_api_key_upstream(store, "stop-outcomes").await?;
        let billing = stop(&upstream, ApiKeyStopReason::Billing);
        ensure!(store.record_api_key_stop(&billing).await?);
        let recorded = store.api_key_stop_recorded_at(&billing).await?;
        ensure!(recorded.is_some_and(|at| at > 0));
        let other = ApiKeyStop {
            generation: Uuid::new_v4(),
            ..billing.clone()
        };
        ensure!(store.api_key_stop_recorded_at(&other).await?.is_none());
        ensure!(
            store
                .expedite_api_key_probe(upstream.id, upstream.revision)
                .await?
        );

        let token = Uuid::new_v4();
        let claimed = require_claim(store, token).await?;
        ensure!(
            store
                .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::RetryAfter(0))
                .await?
        );
        ensure!(
            !store
                .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::RetryAfter(0))
                .await?,
            "a finished lease cannot be finished twice"
        );
        let token = Uuid::new_v4();
        let claimed = require_claim(store, token).await?;
        ensure!(claimed.failures == 1, "RetryAfter counts a failure");
        ensure!(
            store
                .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::RetryAfter(0))
                .await?
        );
        let token = Uuid::new_v4();
        let claimed = require_claim(store, token).await?;
        ensure!(
            claimed.failures == 2,
            "every unsuccessful probe counts so callers can back off progressively"
        );
        ensure!(
            store
                .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::RetryAfter(3_600))
                .await?
        );
        ensure!(
            store.claim_api_key_probe(Uuid::new_v4()).await?.is_none(),
            "RetryAfter schedules the next probe in the future"
        );
        ensure!(
            store.list_api_key_stops().await?[0].failures == 3,
            "failures are visible in the listed stop"
        );
        ensure!(
            store.api_key_stop_recorded_at(&billing).await? == recorded,
            "rescheduling a probe must not change when the stop was recorded"
        );

        ensure!(
            store
                .expedite_api_key_probe(upstream.id, upstream.revision)
                .await?
        );
        let token = Uuid::new_v4();
        let claimed = require_claim(store, token).await?;
        ensure!(
            store
                .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::Recovered)
                .await?
        );
        ensure!(
            store.list_api_key_stops().await?.is_empty(),
            "recovery removes the stop"
        );
        ensure!(
            !store
                .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::Invalid)
                .await?,
            "a late outcome cannot resurrect a recovered stop"
        );

        let second = stop(&upstream, ApiKeyStopReason::Billing);
        ensure!(store.record_api_key_stop(&second).await?);
        ensure!(
            store
                .expedite_api_key_probe(upstream.id, upstream.revision)
                .await?
        );
        let token = Uuid::new_v4();
        let claimed = require_claim(store, token).await?;
        ensure!(claimed.generation == second.generation);
        ensure!(
            store
                .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::Invalid)
                .await?
        );
        let listed = store.list_api_key_stops().await?;
        ensure!(
            listed.len() == 1 && listed[0].reason == ApiKeyStopReason::Invalid,
            "an Invalid probe outcome turns the stop invalid: {listed:?}"
        );
        ensure!(
            !store
                .expedite_api_key_probe(upstream.id, upstream.revision)
                .await?
                && store.claim_api_key_probe(Uuid::new_v4()).await?.is_none(),
            "invalid stops are never probed"
        );
        Ok(())
    }
);

scenario!(
    expedite_and_clear_invalid_are_guarded,
    |storage| async move {
        let store = storage.as_ref();
        let upstream = create_api_key_upstream(store, "stop-clear").await?;
        ensure!(
            !store
                .expedite_api_key_probe(upstream.id, upstream.revision)
                .await?,
            "nothing to expedite without a stop"
        );
        let billing = stop(&upstream, ApiKeyStopReason::Billing);
        ensure!(store.record_api_key_stop(&billing).await?);
        ensure!(
            !store
                .expedite_api_key_probe(upstream.id, upstream.revision + 1)
                .await?,
            "expedite is fenced by the spec revision"
        );
        ensure!(
            !store
                .clear_invalid_api_key_stop(upstream.id, upstream.revision, billing.generation)
                .await?,
            "clear_invalid never clears a billing stop"
        );

        let invalid = stop(&upstream, ApiKeyStopReason::Invalid);
        ensure!(store.record_api_key_stop(&invalid).await?);
        ensure!(
            !store
                .clear_invalid_api_key_stop(upstream.id, upstream.revision, billing.generation)
                .await?,
            "a recheck that observed an older stop generation is fenced"
        );
        ensure!(
            !store
                .clear_invalid_api_key_stop(upstream.id, upstream.revision + 1, invalid.generation)
                .await?,
            "a recheck against another revision is fenced"
        );
        ensure!(
            store
                .clear_invalid_api_key_stop(upstream.id, upstream.revision, invalid.generation)
                .await?
        );
        ensure!(store.list_api_key_stops().await?.is_empty());
        ensure!(
            !store
                .clear_invalid_api_key_stop(upstream.id, upstream.revision, invalid.generation)
                .await?,
            "clearing is idempotent"
        );
        Ok(())
    }
);

pub async fn stops_survive_restart<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    let fixture = backend.create_fixture().await?;
    let result = async {
        let storage = backend.open(&fixture).await?;
        let upstream = create_api_key_upstream(&storage, "stop-restart").await?;
        let invalid = stop(&upstream, ApiKeyStopReason::Invalid);
        ensure!(storage.record_api_key_stop(&invalid).await?);
        let peer = backend.open_independent(&fixture).await?;
        ensure!(
            peer.list_api_key_stops().await? == vec![invalid.clone()],
            "another replica observes the stop"
        );
        drop(storage);
        drop(peer);
        let reopened = backend.open_independent(&fixture).await?;
        ensure!(
            reopened.list_api_key_stops().await? == vec![invalid],
            "a restart keeps the stop"
        );
        Ok(())
    }
    .await;
    backend.teardown(fixture).await?;
    result
}

fn stop(upstream: &UpstreamRecord, reason: ApiKeyStopReason) -> ApiKeyStop {
    ApiKeyStop {
        upstream_id: upstream.id,
        revision: upstream.revision,
        billing_identity_revision: upstream.billing_identity_revision,
        reason,
        billing_kind: None,
        model: "model-a".to_owned(),
        generation: Uuid::new_v4(),
        failures: 0,
    }
}

async fn require_claim<S>(store: &S, token: Uuid) -> Result<ApiKeyStop>
where
    S: UpstreamHealthStateStore + ?Sized,
{
    store
        .claim_api_key_probe(token)
        .await?
        .ok_or_else(|| anyhow::anyhow!("a due billing stop must be claimable"))
}

async fn set_enabled<S>(
    store: &S,
    upstream: &UpstreamRecord,
    enabled: bool,
) -> Result<UpstreamRecord>
where
    S: UpstreamStore + ?Sized,
{
    let current = UpstreamStore::get_by_id(store, upstream.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("upstream {} missing", upstream.id))?;
    Ok(UpstreamStore::update(
        store,
        current.id,
        current.revision,
        UpstreamUpdate {
            enabled: Some(enabled),
            ..UpstreamUpdate::default()
        },
    )
    .await?)
}

fn api_key_create(name: &str) -> UpstreamCreate {
    UpstreamCreate {
        id: Uuid::new_v4(),
        name: name.to_owned(),
        kind: UpstreamKind::AnthropicApiKey,
        base_url: None,
        api_key_ciphertext: Some(vec![1, 2, 3]),
        oauth_tokens: None,
        warmup_enabled: false,
        warmup_dialect_plugin: None,
        workspace_id: None,
        vertex: None,
        vertex_credential_type: None,
        vertex_quota_project_id: None,
        api_key_access: None,
    }
}

fn wif_config(source_name: &str) -> WifConfig {
    wif_config_for_account(source_name, "svac_conformance")
}

fn wif_config_for_account(source_name: &str, service_account_id: &str) -> WifConfig {
    WifConfig::inline(
        WifSubjectSource::File {
            path: format!("/var/run/secrets/tokens/{source_name}"),
        },
        WifExchangeConfig::AnthropicRfc7523 {
            federation_rule_id: "fdrl_conformance".to_owned(),
            organization_id: "org_conformance".to_owned(),
            service_account_id: service_account_id.to_owned(),
            workspace_id: None,
            expected_audience: "https://api.anthropic.com".to_owned(),
        },
    )
}

async fn create_wif_upstream<S: UpstreamStore + ?Sized>(
    store: &S,
    name: &str,
) -> Result<UpstreamRecord> {
    Ok(store
        .create_wif(UpstreamWifCreate {
            id: Uuid::new_v4(),
            name: name.to_owned(),
            kind: UpstreamKind::AnthropicApiKey,
            base_url: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_quota_project_id: None,
            wif_config: wif_config("original"),
        })
        .await?)
}

async fn create_api_key_upstream<S>(store: &S, name: &str) -> Result<UpstreamRecord>
where
    S: UpstreamStore + ?Sized,
{
    Ok(UpstreamStore::create(store, api_key_create(name)).await?)
}
