use std::sync::Arc;

use anyhow::{Result, ensure};
use cc_lb_aead::EncryptedOAuthTokens;
use cc_lb_storage_api::{
    OAuthTokensCreate, StorageError, UpstreamAffinityBinding, UpstreamAffinityKey,
    UpstreamAffinityKind, UpstreamAffinityStore, UpstreamCreate, UpstreamKind, UpstreamRecord,
    UpstreamStore, UpstreamUpdate,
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
                // Gemini caches, files and voices and Muse resources check their owner.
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

/// A Muse binding is valid only for the account that created the resource.
pub async fn muse_bindings_follow_the_account<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    with_conformance_fixture(backend, |storage| async move {
        let store = storage.as_ref();
        let tokens = |byte| OAuthTokensCreate {
            tokens: EncryptedOAuthTokens::from_ciphertext(vec![byte; 8]),
            never_refresh: true,
        };
        let create = |kind: UpstreamKind| UpstreamCreate {
            id: Uuid::new_v4(),
            name: kind.as_str().to_owned(),
            kind,
            base_url: None,
            api_key_ciphertext: (kind == UpstreamKind::MuseApiKey).then(|| vec![1]),
            oauth_tokens: (kind == UpstreamKind::MuseOauth).then(|| tokens(1)),
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        };
        let binding = |upstream: &UpstreamRecord, owner_epoch, value| UpstreamAffinityBinding {
            key: UpstreamAffinityKey {
                principal_id: upstream.id.to_string(),
                provider: "muse".to_owned(),
                // Muse shares this kind with OpenAI, which has no owner check.
                kind: UpstreamAffinityKind::OpenaiResponseId,
                value_sha256: [value; 32],
            },
            upstream_id: upstream.id,
            owner_epoch,
            observed_at_unix_secs: NOW,
            expires_at_unix_secs: None,
        };
        let destination = || UpstreamUpdate {
            base_url: Some(Some("https://gateway.example.test/".parse().unwrap())),
            ..UpstreamUpdate::default()
        };

        let key = store.create(create(UpstreamKind::MuseApiKey)).await?;
        let oauth = store.create(create(UpstreamKind::MuseOauth)).await?;
        for (start, kept, ended) in [
            (
                key,
                vec![
                    UpstreamUpdate {
                        name: Some("renamed-key".to_owned()),
                        ..UpstreamUpdate::default()
                    },
                    UpstreamUpdate {
                        api_key_ciphertext: Some(vec![2]),
                        same_account: true,
                        ..UpstreamUpdate::default()
                    },
                ],
                vec![
                    UpstreamUpdate {
                        api_key_ciphertext: Some(vec![3]),
                        ..UpstreamUpdate::default()
                    },
                    destination(),
                ],
            ),
            (
                oauth,
                vec![UpstreamUpdate {
                    oauth_tokens: Some(tokens(2)),
                    same_account: true,
                    ..UpstreamUpdate::default()
                }],
                vec![
                    UpstreamUpdate {
                        oauth_tokens: Some(tokens(3)),
                        ..UpstreamUpdate::default()
                    },
                    destination(),
                ],
            ),
        ] {
            let bound = binding(&start, start.owner_epoch, 1);
            store
                .bind_upstream_affinities(std::slice::from_ref(&bound), NOW, TTL_SECS)
                .await?;
            let resolves = async |binding: &UpstreamAffinityBinding| {
                store
                    .resolve_upstream_affinities(std::slice::from_ref(&binding.key), NOW, TTL_SECS)
                    .await
                    .map(|found| found.len() == 1)
            };
            let mut current = start;
            for update in kept {
                current = store.update(current.id, current.revision, update).await?;
                ensure!(resolves(&bound).await?, "an edit dropped a valid binding");
            }
            if current.kind == UpstreamKind::MuseOauth {
                store
                    .store_oauth_tokens(current.id, current.revision, tokens(4).tokens, true)
                    .await?;
                current = store
                    .complete_refresh(current.id, Uuid::new_v4(), tokens(5).tokens)
                    .await?;
                ensure!(
                    resolves(&bound).await?,
                    "reconnect or renewal dropped a valid binding"
                );
            }
            for (value, update) in (2..).zip(ended) {
                let before = binding(&current, current.owner_epoch, value);
                store
                    .bind_upstream_affinities(std::slice::from_ref(&before), NOW, TTL_SECS)
                    .await?;
                current = store.update(current.id, current.revision, update).await?;
                ensure!(!resolves(&before).await?, "the old account still owns it");
                // A response that was in flight during the change arrives late.
                let late = binding(&current, before.owner_epoch, value + 10);
                ensure!(
                    matches!(
                        store.bind_upstream_affinities(&[late], NOW, TTL_SECS).await,
                        Err(StorageError::Conflict { .. })
                    ),
                    "a late response was bound to the new account"
                );
            }
        }
        Ok(())
    })
    .await
}

/// Gemini files, voices and interactions belong to the identity that created them.
pub async fn gemini_resources_follow_the_owner_identity<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    with_conformance_fixture(backend, |storage| async move {
        let store = storage.as_ref();
        let owner = store
            .create(UpstreamCreate {
                id: Uuid::new_v4(),
                name: "gemini-resources".to_owned(),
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
            .await?;
        let binding = |kind, owner_epoch, value| UpstreamAffinityBinding {
            key: UpstreamAffinityKey {
                principal_id: "principal-a".to_owned(),
                provider: "gemini".to_owned(),
                kind,
                value_sha256: [value; 32],
            },
            upstream_id: owner.id,
            owner_epoch,
            observed_at_unix_secs: NOW,
            expires_at_unix_secs: None,
        };
        let kinds = [
            UpstreamAffinityKind::GeminiFileId,
            UpstreamAffinityKind::GeminiVoice,
            UpstreamAffinityKind::GeminiInteractionId,
        ];
        let first = kinds.map(|kind| binding(kind, 0, 1));
        let keys: Vec<_> = first.iter().map(|binding| binding.key.clone()).collect();
        store
            .bind_upstream_affinities(&first, NOW, TTL_SECS)
            .await?;
        ensure!(
            store
                .resolve_upstream_affinities(&keys, NOW, TTL_SECS)
                .await?
                .len()
                == kinds.len()
        );

        store
            .update(
                owner.id,
                owner.revision,
                UpstreamUpdate {
                    base_url: Some(Some("https://gemini.example.test/".parse().unwrap())),
                    ..UpstreamUpdate::default()
                },
            )
            .await?;

        ensure!(
            store
                .resolve_upstream_affinities(&keys, NOW, TTL_SECS)
                .await?
                .is_empty(),
            "a binding of the old identity must not resolve"
        );
        for kind in kinds {
            ensure!(
                store
                    .bind_upstream_affinities(&[binding(kind, 0, 2)], NOW, TTL_SECS)
                    .await
                    .is_err(),
                "{kind:?} must not bind to an old identity"
            );
            store
                .bind_upstream_affinities(&[binding(kind, 1, 3)], NOW, TTL_SECS)
                .await?;
        }
        Ok(())
    })
    .await
}
