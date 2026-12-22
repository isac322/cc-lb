use std::sync::Arc;

use anyhow::{Result, ensure};
use cc_lb_storage_api::{
    UpstreamAffinityBinding, UpstreamAffinityKey, UpstreamAffinityKind, UpstreamAffinityStore,
    UpstreamCreate, UpstreamKind, UpstreamStore,
};
use uuid::Uuid;

use crate::harness::{ConformanceBackend, with_conformance_fixture};

const NOW: u64 = 100;
const TTL_SECS: u64 = 1_000;

/// Every kind is storable, and unbinding a deleted resource drops only the
/// exact principal, provider, kind and value.
pub async fn unbind_removes_only_the_exact_resource<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    with_conformance_fixture(backend, |storage| async move {
        let store = storage.as_ref();
        let upstream_id = store
            .create(UpstreamCreate {
                id: Uuid::new_v4(),
                name: "affinity-kinds".to_owned(),
                // Gemini cached content is the only kind that checks its owner.
                kind: UpstreamKind::GeminiApiKey,
                base_url: None,
                api_key_ciphertext: Some(vec![1]),
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                api_key_access: None,
            })
            .await?
            .id;
        let key = |principal: &str, kind, value| UpstreamAffinityKey {
            principal_id: principal.to_owned(),
            provider: "muse".to_owned(),
            kind,
            value_sha256: [value; 32],
        };
        let mut keys: Vec<_> = UpstreamAffinityKind::ALL
            .into_iter()
            .map(|kind| key("principal-a", kind, 1))
            .collect();
        keys.push(key("principal-a", UpstreamAffinityKind::MuseFileId, 2));
        keys.push(key("principal-b", UpstreamAffinityKind::MuseFileId, 1));
        let bindings: Vec<_> = keys
            .iter()
            .map(|key| UpstreamAffinityBinding {
                key: key.clone(),
                upstream_id,
                owner_epoch: 0,
                observed_at_unix_secs: NOW,
                expires_at_unix_secs: None,
            })
            .collect();
        store
            .bind_upstream_affinities(&bindings, NOW, TTL_SECS)
            .await?;
        ensure!(
            store
                .resolve_upstream_affinities(&keys, NOW, TTL_SECS)
                .await?
                .len()
                == keys.len()
        );

        let removed = [
            key("principal-a", UpstreamAffinityKind::MuseFileId, 1),
            key("principal-a", UpstreamAffinityKind::Muse3dJobId, 1),
            key("principal-a", UpstreamAffinityKind::MuseVideoId, 9),
        ];
        store.unbind_upstream_affinities(&removed).await?;
        store.unbind_upstream_affinities(&[]).await?;

        let remaining = store
            .resolve_upstream_affinities(&keys, NOW, TTL_SECS)
            .await?;
        ensure!(remaining.len() == keys.len() - 2);
        ensure!(
            remaining
                .iter()
                .all(|binding| !removed.contains(&binding.key))
        );
        Ok(())
    })
    .await
}
