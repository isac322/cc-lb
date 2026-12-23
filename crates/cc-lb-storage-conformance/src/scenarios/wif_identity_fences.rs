use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use cc_lb_domain::{VertexApiVersion, WifExchangeConfig, WifSubjectSource};
use cc_lb_storage_api::upstream::{UpstreamStatusUpdate, WIF_RECONFIGURATION_REQUIRED};
use cc_lb_storage_api::{
    ApiKeyProbeOutcome, ApiKeyStop, ApiKeyStopReason, UpstreamCreate, UpstreamHealthStateStore,
    UpstreamKind, UpstreamRecord, UpstreamStore, UpstreamUpdate, UpstreamWifCreate, VertexTarget,
    VertexUpstreamConfig, WifConfig, WifCredentialWriteOptions,
};
use uuid::Uuid;

use crate::harness::{ConformanceBackend, with_conformance_fixture};

pub async fn billing_fence<B: ConformanceBackend>(backend: Arc<B>) -> Result<()> {
    with_conformance_fixture(Arc::clone(&backend), |storage| async move {
        let store = storage.as_ref();
        let original = create_wif(
            store,
            UpstreamKind::AnthropicApiKey,
            None,
            anthropic("source-a", "svac_a"),
        )
        .await?;
        let old_observation = billing(&original);
        let renamed = update(
            store,
            &original,
            UpstreamUpdate {
                name: Some("wif-fences-renamed".to_owned()),
                ..Default::default()
            },
        )
        .await?;
        ensure!(
            store.record_api_key_stop(&old_observation).await?,
            "in-flight billing must survive rename"
        );
        let rotated = store
            .set_wif_credential(
                original.id,
                renamed.revision,
                anthropic("source-b", "svac_a"),
            )
            .await?;
        ensure!(rotated.wif_auth_revision > renamed.wif_auth_revision);
        ensure!(rotated.billing_identity_revision == original.billing_identity_revision);
        ensure!(store.list_api_key_stops().await?[0].generation == old_observation.generation);
        let replaced = store
            .set_wif_credential(
                original.id,
                rotated.revision,
                anthropic("source-b", "svac_b"),
            )
            .await?;
        ensure!(replaced.billing_identity_revision == replaced.revision);
        ensure!(!store.record_api_key_stop(&old_observation).await?);
        ensure!(store.list_api_key_stops().await?.is_empty());
        Ok(())
    })
    .await?;
    with_conformance_fixture(backend, |storage| async move {
        let store = storage.as_ref();
        let original = create_stored(store, UpstreamKind::AnthropicApiKey, None).await?;
        let before = billing(&original);
        let identical = update(
            store,
            &original,
            UpstreamUpdate {
                api_key_ciphertext: Some(vec![1]),
                ..Default::default()
            },
        )
        .await?;
        ensure!(
            store.record_api_key_stop(&before).await?,
            "identical stored ciphertext preserves identity"
        );
        let moved = move_stored_billing_target(
            store,
            &identical,
            UpstreamUpdate {
                base_url: Some(Some("https://new-key-target.example.test/".parse()?)),
                ..Default::default()
            },
        )
        .await?;
        ensure!(store.record_api_key_stop(&billing(&moved)).await?);
        let workspace = move_stored_billing_target(
            store,
            &moved,
            UpstreamUpdate {
                workspace_id: Some(Some("wrkspc_new".to_owned())),
                ..Default::default()
            },
        )
        .await?;
        let before_rotation = billing(&workspace);
        ensure!(store.record_api_key_stop(&before_rotation).await?);
        let replaced = update(
            store,
            &workspace,
            UpstreamUpdate {
                api_key_ciphertext: Some(vec![2]),
                ..Default::default()
            },
        )
        .await?;
        ensure!(store.list_api_key_stops().await?.is_empty());
        ensure!(
            !store.record_api_key_stop(&before_rotation).await?,
            "a late report must not undo the secret trigger"
        );
        ensure!(store.record_api_key_stop(&billing(&replaced)).await?);
        store.soft_delete(replaced.id, replaced.revision).await?;
        let deleted = current(store, replaced.id).await?;
        ensure!(deleted.billing_identity_revision == deleted.revision);
        ensure!(store.list_api_key_stops().await?.is_empty());
        Ok(())
    })
    .await
}

pub async fn vertex_fallback_locations<B: ConformanceBackend>(backend: Arc<B>) -> Result<()> {
    with_conformance_fixture(Arc::clone(&backend), |storage| async move {
        let store = storage.as_ref();
        let vertex = |location: &str, fallbacks: &[&str]| VertexUpstreamConfig {
            fallback_locations: fallbacks.iter().map(|&location| location.into()).collect(),
            ..vertex("project-one", location)
        };
        let edit = |config| UpstreamUpdate {
            vertex: Some(Some(config)),
            ..Default::default()
        };
        let created = create_stored(
            store,
            UpstreamKind::VertexCredential,
            Some(vertex("global", &["us", "eu"])),
        )
        .await?;
        ensure!(created.vertex == Some(vertex("global", &["us", "eu"])));
        ensure!(current(store, created.id).await? == created);
        ensure!(store.list(None, 10).await? == std::slice::from_ref(&created));

        let reordered = update(store, &created, edit(vertex("global", &["eu", "us"]))).await?;
        ensure!(reordered.vertex == Some(vertex("global", &["eu", "us"])));
        ensure!(reordered.revision == created.revision + 1);
        ensure!(reordered.owner_epoch == created.owner_epoch);
        let renamed = update(
            store,
            &reordered,
            UpstreamUpdate {
                name: Some("renamed".to_owned()),
                ..Default::default()
            },
        )
        .await?;
        ensure!(renamed.vertex == reordered.vertex);
        let moved = update(store, &renamed, edit(vertex("us-east1", &["eu", "us"]))).await?;
        ensure!(moved.owner_epoch == renamed.owner_epoch + 1);

        let base_url = UpstreamUpdate {
            base_url: Some(Some("https://vertex.example.test".parse()?)),
            ..Default::default()
        };
        ensure!(update(store, &moved, base_url.clone()).await.is_err());
        let cleared = update(store, &moved, edit(vertex("us-east1", &[]))).await?;
        ensure!(cleared.vertex == Some(vertex("us-east1", &[])));
        ensure!(cleared.owner_epoch == moved.owner_epoch);
        update(store, &cleared, base_url).await?;
        Ok(())
    })
    .await?;
    with_conformance_fixture(backend, |storage| async move {
        let store = storage.as_ref();
        let config = WifConfig::inline(
            WifSubjectSource::GcpMetadata {
                service_account: None,
                audience: String::new(),
            },
            WifExchangeConfig::GoogleDirectMetadata {
                service_account: None,
                quota_project_id: None,
                scopes: Vec::new(),
            },
        );
        let fallbacks = |record: &UpstreamRecord| {
            record
                .vertex
                .as_ref()
                .map(|vertex| vertex.fallback_locations.clone())
                .unwrap_or_default()
        };
        let created = create_wif(
            store,
            UpstreamKind::VertexCredential,
            Some(VertexUpstreamConfig {
                fallback_locations: vec!["us".into()],
                ..vertex("project-one", "global")
            }),
            config.clone(),
        )
        .await?;
        ensure!(fallbacks(&created) == ["us".into()]);

        // The admin edit resubmits the unchanged target and verifies the exchange.
        let extended = store
            .set_wif_credential_with_options(
                created.id,
                created.revision,
                config.clone(),
                WifCredentialWriteOptions {
                    base_url_update: Some(None),
                    vertex_project_id: Some("project-one".to_owned()),
                    vertex_location: Some("global".to_owned()),
                    vertex_fallback_locations: Some(vec!["us".into(), "eu".into()]),
                    verified_exchange: true,
                    ..Default::default()
                },
            )
            .await?;
        ensure!(fallbacks(&extended) == ["us".into(), "eu".into()]);
        ensure!(extended.revision == created.revision + 1);
        ensure!(extended.owner_epoch == created.owner_epoch);

        let moved = store
            .set_wif_credential_with_options(
                extended.id,
                extended.revision,
                config.clone(),
                WifCredentialWriteOptions {
                    vertex_location: Some("us-east1".to_owned()),
                    ..Default::default()
                },
            )
            .await?;
        ensure!(fallbacks(&moved) == fallbacks(&extended));
        ensure!(moved.owner_epoch == extended.owner_epoch + 1);

        let moved_and_cleared = store
            .set_wif_credential_with_options(
                moved.id,
                moved.revision,
                config,
                WifCredentialWriteOptions {
                    vertex_location: Some("global".to_owned()),
                    vertex_fallback_locations: Some(Vec::new()),
                    ..Default::default()
                },
            )
            .await?;
        ensure!(fallbacks(&moved_and_cleared).is_empty());
        ensure!(moved_and_cleared.owner_epoch == moved.owner_epoch + 1);
        Ok(())
    })
    .await
}

pub async fn vertex_target_parity<B: ConformanceBackend>(backend: Arc<B>) -> Result<()> {
    with_conformance_fixture(backend, |storage| async move {
        let store = storage.as_ref();
        let config = WifConfig::inline(
            WifSubjectSource::GcpMetadata {
                service_account: None,
                audience: String::new(),
            },
            WifExchangeConfig::GoogleDirectMetadata {
                service_account: None,
                quota_project_id: None,
                scopes: Vec::new(),
            },
        );
        let original = create_wif(
            store,
            UpstreamKind::VertexCredential,
            Some(vertex("project-one", "us-east1")),
            config.clone(),
        )
        .await?;
        let original_stop = billing(&original);
        ensure!(store.record_api_key_stop(&original_stop).await?);
        let latched = terminal(store, &original).await?;
        let patched = update(
            store,
            &latched,
            UpstreamUpdate {
                vertex: Some(Some(vertex("project-one", "us-west1"))),
                ..Default::default()
            },
        )
        .await?;
        let put = store
            .set_wif_credential_with_options(
                patched.id,
                patched.revision,
                config.clone(),
                WifCredentialWriteOptions {
                    vertex_location: Some("us-central1".to_owned()),
                    ..Default::default()
                },
            )
            .await?;
        for record in [&patched, &put] {
            ensure!(record.billing_identity_revision == original.billing_identity_revision);
            ensure!(record.wif_auth_revision == latched.wif_auth_revision);
            ensure!(record.last_apply_error.as_deref() == Some(WIF_RECONFIGURATION_REQUIRED));
        }
        ensure!(store.list_api_key_stops().await?[0].generation == original_stop.generation);

        let patched_project = update(
            store,
            &put,
            UpstreamUpdate {
                vertex: Some(Some(vertex("project-two", "us-central1"))),
                ..Default::default()
            },
        )
        .await?;
        ensure!(patched_project.billing_identity_revision == patched_project.revision);
        ensure!(store.list_api_key_stops().await?.is_empty());
        ensure!(
            store
                .clear_wif_credential_failure(patched_project.id, patched_project.revision)
                .await?
        );
        let healthy = current(store, patched_project.id).await?;
        let second_stop = billing(&healthy);
        ensure!(store.record_api_key_stop(&second_stop).await?);
        let put_project = store
            .set_wif_credential_with_options(
                healthy.id,
                healthy.revision,
                config,
                WifCredentialWriteOptions {
                    vertex_project_id: Some("project-three".to_owned()),
                    ..Default::default()
                },
            )
            .await?;
        ensure!(put_project.billing_identity_revision == put_project.revision);
        ensure!(store.list_api_key_stops().await?.is_empty());
        ensure!(!store.record_api_key_stop(&second_stop).await?);

        let stored = create_stored(
            store,
            UpstreamKind::VertexCredential,
            Some(vertex("project-one", "us-east1")),
        )
        .await?;
        let before_location = billing(&stored);
        let stored_location = update(
            store,
            &stored,
            UpstreamUpdate {
                vertex: Some(Some(vertex("project-one", "us-central1"))),
                ..Default::default()
            },
        )
        .await?;
        ensure!(store.record_api_key_stop(&before_location).await?);
        let stored_project = move_stored_billing_target(
            store,
            &stored_location,
            UpstreamUpdate {
                vertex: Some(Some(vertex("project-two", "us-central1"))),
                ..Default::default()
            },
        )
        .await?;
        ensure!(store.record_api_key_stop(&billing(&stored_project)).await?);
        move_stored_billing_target(
            store,
            &stored_project,
            UpstreamUpdate {
                vertex_quota_project_id: Some(Some("quota-project".to_owned())),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    })
    .await
}

pub async fn verified_recovery<B: ConformanceBackend>(backend: Arc<B>) -> Result<()> {
    with_conformance_fixture(backend, |storage| async move {
        let store = storage.as_ref();
        let config = anthropic("source-a", "svac_a");
        let original =
            create_wif(store, UpstreamKind::AnthropicApiKey, None, config.clone()).await?;
        let stop = billing(&original);
        ensure!(store.record_api_key_stop(&stop).await?);
        ensure!(store.claim_api_key_probe(Uuid::new_v4()).await?.is_none());
        ensure!(
            !store
                .clear_wif_credential_failure(original.id, original.revision + 1)
                .await?
        );
        ensure!(
            store.claim_api_key_probe(Uuid::new_v4()).await?.is_none(),
            "stale verification must not expedite"
        );
        ensure!(
            store
                .clear_wif_credential_failure(original.id, original.revision)
                .await?,
            "a matching healthy recheck advances the authentication fence"
        );
        let checked = current(store, original.id).await?;
        ensure!(checked.revision == original.revision + 1);
        ensure!(checked.wif_auth_revision == checked.revision);
        ensure!(checked.owner_epoch == original.owner_epoch);
        ensure!(checked.billing_identity_revision == original.billing_identity_revision);
        ensure!(
            terminal(store, &original).await.is_err(),
            "terminal evidence from a mint started before recheck must not relatch the credential"
        );
        ensure!(
            current(store, original.id)
                .await?
                .last_apply_error
                .is_none()
        );
        let lease = Uuid::new_v4();
        let claimed = store
            .claim_api_key_probe(lease)
            .await?
            .context("healthy verified recheck expedited billing")?;
        ensure!(
            store
                .finish_api_key_probe(&claimed, lease, ApiKeyProbeOutcome::RetryAfter(600))
                .await?
        );
        ensure!(store.claim_api_key_probe(Uuid::new_v4()).await?.is_none());
        let latched = terminal(store, &checked).await?;
        ensure!(latched.wif_auth_revision > checked.wif_auth_revision);
        ensure!(
            latched.owner_epoch == original.owner_epoch,
            "terminal status must not invalidate continuation ownership"
        );
        let disabled = update(
            store,
            &latched,
            UpstreamUpdate {
                enabled: Some(false),
                ..Default::default()
            },
        )
        .await?;
        let unchecked = store
            .set_wif_credential(disabled.id, disabled.revision, config.clone())
            .await?;
        ensure!(unchecked.last_apply_error.as_deref() == Some(WIF_RECONFIGURATION_REQUIRED));
        ensure!(
            !store
                .clear_wif_credential_failure(unchecked.id, disabled.revision)
                .await?
        );
        let verified = store
            .set_wif_credential_with_options(
                unchecked.id,
                unchecked.revision,
                config.clone(),
                WifCredentialWriteOptions {
                    verified_exchange: true,
                    ..Default::default()
                },
            )
            .await?;
        ensure!(!verified.enabled && verified.last_apply_error.is_none());
        ensure!(verified.wif_auth_revision == verified.revision);
        ensure!(verified.billing_identity_revision == original.billing_identity_revision);
        ensure!(store.claim_api_key_probe(Uuid::new_v4()).await?.is_none());
        ensure!(
            store
                .clear_wif_credential_failure(verified.id, verified.revision)
                .await?
        );
        let checked_while_disabled = current(store, verified.id).await?;
        ensure!(!checked_while_disabled.enabled);
        ensure!(checked_while_disabled.revision == verified.revision + 1);
        ensure!(checked_while_disabled.wif_auth_revision == checked_while_disabled.revision);
        ensure!(checked_while_disabled.owner_epoch == verified.owner_epoch);
        let enabled = update(
            store,
            &checked_while_disabled,
            UpstreamUpdate {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .await?;
        let lease = Uuid::new_v4();
        let reprobe = store
            .claim_api_key_probe(lease)
            .await?
            .context("verified disabled save made retained billing stop due on enable")?;
        ensure!(reprobe.revision == enabled.revision && reprobe.generation == claimed.generation);
        ensure!(
            store
                .finish_api_key_probe(&reprobe, lease, ApiKeyProbeOutcome::RetryAfter(600))
                .await?
        );
        let unchecked = store
            .set_wif_credential(enabled.id, enabled.revision, config.clone())
            .await?;
        ensure!(
            store.claim_api_key_probe(Uuid::new_v4()).await?.is_none(),
            "unverified save cannot accelerate recovery"
        );
        let saved = store
            .set_wif_credential_with_options(
                unchecked.id,
                unchecked.revision,
                config,
                WifCredentialWriteOptions {
                    verified_exchange: true,
                    ..Default::default()
                },
            )
            .await?;
        let reprobe = store
            .claim_api_key_probe(Uuid::new_v4())
            .await?
            .context("healthy verified save expedited billing")?;
        ensure!(reprobe.revision == saved.revision && reprobe.generation == claimed.generation);
        Ok(())
    })
    .await
}

fn billing(record: &UpstreamRecord) -> ApiKeyStop {
    ApiKeyStop {
        upstream_id: record.id,
        revision: record.revision,
        billing_identity_revision: record.billing_identity_revision,
        reason: ApiKeyStopReason::Billing,
        billing_kind: None,
        model: "fixture-model".to_owned(),
        generation: Uuid::new_v4(),
        failures: 0,
    }
}

fn anthropic(source: &str, account: &str) -> WifConfig {
    WifConfig::inline(
        WifSubjectSource::File {
            path: format!("/var/run/secrets/tokens/{source}"),
        },
        WifExchangeConfig::AnthropicRfc7523 {
            federation_rule_id: "fdrl_fixture".to_owned(),
            organization_id: "org_fixture".to_owned(),
            service_account_id: account.to_owned(),
            workspace_id: None,
            expected_audience: "https://api.anthropic.com".to_owned(),
        },
    )
}

fn vertex(project: &str, location: &str) -> VertexUpstreamConfig {
    VertexUpstreamConfig {
        target: VertexTarget::Regional {
            project_id: project.into(),
            location: location.into(),
        },
        api_version: VertexApiVersion::V1,
        fallback_locations: Vec::new(),
    }
}

async fn create_wif(
    store: &impl UpstreamStore,
    kind: UpstreamKind,
    vertex: Option<VertexUpstreamConfig>,
    wif_config: WifConfig,
) -> Result<UpstreamRecord> {
    Ok(store
        .create_wif(UpstreamWifCreate {
            id: Uuid::new_v4(),
            name: "wif-fences".to_owned(),
            kind,
            base_url: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex,
            vertex_quota_project_id: None,
            wif_config,
        })
        .await?)
}

async fn terminal(store: &impl UpstreamStore, record: &UpstreamRecord) -> Result<UpstreamRecord> {
    store
        .set_status(
            record.id,
            UpstreamStatusUpdate {
                expected_spec_revision: Some(record.revision),
                last_apply_error: Some(Some(WIF_RECONFIGURATION_REQUIRED.to_owned())),
                ..Default::default()
            },
        )
        .await?;
    current(store, record.id).await
}

async fn create_stored(
    store: &impl UpstreamStore,
    kind: UpstreamKind,
    vertex: Option<VertexUpstreamConfig>,
) -> Result<UpstreamRecord> {
    Ok(store
        .create(UpstreamCreate {
            id: Uuid::new_v4(),
            name: "stored-secret-fence".to_owned(),
            kind,
            base_url: None,
            api_key_ciphertext: Some(vec![1]),
            oauth_tokens: None,
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex,
            vertex_credential_type: (kind == UpstreamKind::VertexCredential)
                .then_some(cc_lb_domain::VertexCredentialType::ServiceAccount),
            vertex_quota_project_id: None,
            api_key_access: None,
        })
        .await?)
}

async fn move_stored_billing_target(
    store: &(impl UpstreamStore + UpstreamHealthStateStore),
    original: &UpstreamRecord,
    edit: UpstreamUpdate,
) -> Result<UpstreamRecord> {
    let held = store
        .list_api_key_stops()
        .await?
        .pop()
        .context("expected held stop")?;
    let delayed = billing(original);
    let moved = update(store, original, edit).await?;
    ensure!(moved.billing_identity_revision == moved.revision);
    ensure!(store.list_api_key_stops().await?[0].generation == held.generation);
    // Remove the hold first: a duplicate insert would otherwise fail even with no revision fence.
    ensure!(
        store
            .expedite_api_key_probe(moved.id, moved.revision)
            .await?
    );
    let token = Uuid::new_v4();
    let claimed = store
        .claim_api_key_probe(token)
        .await?
        .context("expected expedited stop")?;
    ensure!(
        store
            .finish_api_key_probe(&claimed, token, ApiKeyProbeOutcome::Recovered)
            .await?
    );
    ensure!(
        !store.record_api_key_stop(&delayed).await?,
        "observation from previous target must be rejected"
    );
    Ok(moved)
}

async fn current(store: &impl UpstreamStore, id: Uuid) -> Result<UpstreamRecord> {
    store
        .get_by_id(id)
        .await?
        .context("expected persisted upstream")
}

async fn update(
    store: &impl UpstreamStore,
    record: &UpstreamRecord,
    update: UpstreamUpdate,
) -> Result<UpstreamRecord> {
    Ok(store.update(record.id, record.revision, update).await?)
}
