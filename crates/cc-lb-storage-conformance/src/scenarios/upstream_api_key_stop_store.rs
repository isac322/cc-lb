//! Replicated stop conformance for stored API keys and WIF upstreams.
//! Every scenario runs unchanged against SQLite and Postgres and needs no clock control:
//! `RetryAfter(0)` and `expedite_api_key_probe` make a stop due "now".

use std::sync::Arc;

use anyhow::{Result, ensure};
use cc_lb_domain::{WifExchangeConfig, WifSubjectSource};
use cc_lb_storage_api::upstream::{UpstreamStatusUpdate, WIF_RECONFIGURATION_REQUIRED};
use cc_lb_storage_api::{
    ApiKeyProbeOutcome, ApiKeyStop, ApiKeyStopReason, UpstreamApiKeyStore, UpstreamCreate,
    UpstreamHealthStateStore, UpstreamKind, UpstreamRecord, UpstreamStore, UpstreamUpdate,
    UpstreamWifCreate, WifConfig,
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
    wif_terminal_auth_suspends_automated_requests(Arc::clone(&backend)).await?;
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
            priority_retry: false,
            target: VertexTarget::Express,
            api_version: VertexApiVersion::V1,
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
    let stop_before = stop(&upstream, ApiKeyStopReason::Billing);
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
    ensure!(store.record_api_key_stop(&stop_before).await?);
    ensure!(
        !store
            .record_api_key_stop(&stop(&upstream, ApiKeyStopReason::Invalid))
            .await?
    );
    let observed = store
        .wif_billing_stop_since(upstream.id, upstream.revision)
        .await?;
    ensure!(observed.is_some_and(|secs| secs > 0));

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
    ensure!(
        store
            .wif_billing_stop_since(upstream.id, renamed.revision)
            .await?
            == observed
    );
    ensure!(
        store
            .wif_billing_stop_since(upstream.id, upstream.revision)
            .await?
            .is_none()
    );
    ensure!(
        store
            .expedite_api_key_probe(upstream.id, renamed.revision)
            .await?
    );

    let disabled = set_enabled(store, &renamed, false).await?;
    ensure!(
        store
            .wif_billing_stop_since(upstream.id, disabled.revision)
            .await?
            .is_none()
    );
    ensure!(store.list_api_key_stops().await?.is_empty());
    ensure!(store.claim_api_key_probe(Uuid::new_v4()).await?.is_none());
    ensure!(
        !store
            .record_api_key_stop(&stop(&disabled, ApiKeyStopReason::Billing))
            .await?
    );

    let enabled = set_enabled(store, &disabled, true).await?;
    ensure!(
        store
            .wif_billing_stop_since(upstream.id, enabled.revision)
            .await?
            == observed
    );
    let lease = Uuid::new_v4();
    let claimed = require_claim(store, lease).await?;
    ensure!(claimed.revision == enabled.revision && claimed.generation == stop_before.generation);
    ensure!(
        !store
            .finish_api_key_probe(&claimed, lease, ApiKeyProbeOutcome::Invalid)
            .await?
    );

    let rotated = store
        .set_wif_credential(upstream.id, enabled.revision, wif_config("replacement"))
        .await?;
    ensure!(store.list_api_key_stops().await?.is_empty());
    ensure!(
        store
            .wif_billing_stop_since(upstream.id, rotated.revision)
            .await?
            .is_none()
    );
    ensure!(!store.record_api_key_stop(&claimed).await?);
    ensure!(
        !store
            .finish_api_key_probe(&claimed, lease, ApiKeyProbeOutcome::Recovered)
            .await?
    );
    ensure!(
        store
            .record_api_key_stop(&stop(&rotated, ApiKeyStopReason::Billing))
            .await?
    );

    let moved = UpstreamStore::update(
        store,
        rotated.id,
        rotated.revision,
        UpstreamUpdate {
            base_url: Some(Some("https://replacement.example.test".parse()?)),
            ..Default::default()
        },
    )
    .await?;
    ensure!(
        store
            .wif_billing_stop_since(moved.id, moved.revision)
            .await?
            .is_none()
    );
    ensure!(store.list_api_key_stops().await?.is_empty());
    Ok(())
});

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
        ensure!(store.set_status(id, terminal_status(None)).await.is_err());
        ensure!(
            store
                .set_status(id, terminal_status(Some(upstream.revision + 1)))
                .await
                .is_err()
        );
        store
            .set_status(id, terminal_status(Some(upstream.revision)))
            .await?;
        let latched = UpstreamStore::get_by_id(store, id).await?.unwrap();
        ensure!(latched.revision == upstream.revision + 1);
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
        ensure!(
            store
                .wif_billing_stop_since(id, upstream.revision)
                .await?
                .is_some()
        );

        let disabled = set_enabled(store, &upstream, false).await?;
        ensure!(
            !store
                .clear_wif_credential_failure(id, disabled.revision)
                .await?
        );
        let enabled = set_enabled(store, &disabled, true).await?;
        ensure!(store.claim_api_key_probe(Uuid::new_v4()).await?.is_none());
        ensure!(
            store
                .clear_wif_credential_failure(id, enabled.revision)
                .await?
        );
        upstream = UpstreamStore::get_by_id(store, id).await?.unwrap();
        ensure!(upstream.revision == enabled.revision + 1 && upstream.last_apply_error.is_none());
        ensure!(
            !store
                .clear_wif_credential_failure(id, upstream.revision)
                .await?
        );
        ensure!(
            store
                .set_status(id, terminal_status(Some(enabled.revision)))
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
                .wif_billing_stop_since(id, upstream.revision)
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
    disabled_upstream_keeps_stop_but_skips_probes,
    |storage| async move {
        let store = storage.as_ref();
        let upstream = create_api_key_upstream(store, "stop-disabled").await?;
        let billing = stop(&upstream, ApiKeyStopReason::Billing);
        ensure!(store.record_api_key_stop(&billing).await?);
        ensure!(
            store
                .expedite_api_key_probe(upstream.id, upstream.revision)
                .await?
        );

        let disabled = set_enabled(store, &upstream, false).await?;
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
            "a disabled upstream accepts no new stop"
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
        reason,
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
    WifConfig::inline(
        WifSubjectSource::File {
            path: format!("/var/run/secrets/tokens/{source_name}"),
        },
        WifExchangeConfig::AnthropicRfc7523 {
            federation_rule_id: "fdrl_conformance".to_owned(),
            organization_id: "org_conformance".to_owned(),
            service_account_id: "svac_conformance".to_owned(),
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
