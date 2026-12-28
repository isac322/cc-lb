use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use cc_lb_storage_api::{
    AsyncJobKey, AsyncJobKind, AsyncJobRecord, AsyncJobSettlement, AsyncJobSettlementStore,
    Provider, UpstreamCreate, UpstreamKind, UpstreamRecordId, UpstreamStore,
};
use uuid::Uuid;

use crate::harness::{ConformanceBackend, with_conformance_fixture};

const CONCURRENT_SETTLERS: usize = 16;

/// Many requests can observe the terminal usage of one job at once, through
/// separate replicas. Exactly one of them may record the cost.
pub async fn concurrent_settlement_is_claimed_once<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    let fixture = backend.create_fixture().await?;
    let result = async {
        let first = Arc::new(backend.open(&fixture).await?);
        let second = Arc::new(backend.open_independent(&fixture).await?);
        let upstream_id = create_upstream(first.as_ref(), "settlement-race").await?;
        let record = job(upstream_id, AsyncJobKind::Video, "video_1");
        first.record_created(record.clone()).await?;

        let start = Arc::new(tokio::sync::Barrier::new(CONCURRENT_SETTLERS));
        let settlers: Vec<_> = (0..CONCURRENT_SETTLERS)
            .map(|index| {
                let storage = Arc::clone(if index % 2 == 0 { &first } else { &second });
                let key = record.key.clone();
                let start = Arc::clone(&start);
                tokio::spawn(async move {
                    start.wait().await;
                    storage.try_settle(&key, 100 + index as i64).await
                })
            })
            .collect();
        let mut claims = Vec::new();
        for settler in settlers {
            match settler.await?? {
                AsyncJobSettlement::Claimed(claimed) => claims.push(claimed),
                AsyncJobSettlement::AlreadySettled => {}
                AsyncJobSettlement::NotRecorded => bail!("a recorded job must stay known"),
            }
        }
        ensure!(
            claims == [record.clone()],
            "exactly one settler must receive the creation record, got {claims:?}"
        );

        // A repeated creation observation must not reopen the settled job.
        first.record_created(record.clone()).await?;
        ensure!(first.try_settle(&record.key, 200).await? == AsyncJobSettlement::AlreadySettled);
        Ok(())
    }
    .await;
    backend.teardown(fixture).await?;
    result
}

pub async fn settlement_is_scoped_to_the_exact_job<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    with_conformance_fixture(backend, |storage| async move {
        let store = storage.as_ref();
        let owner = create_upstream(store, "settlement-owner").await?;
        let other = create_upstream(store, "settlement-other").await?;
        let video = job(owner, AsyncJobKind::Video, "job_1");
        ensure!(
            store.try_settle(&video.key, 1).await? == AsyncJobSettlement::NotRecorded,
            "a job without a creation record must stay claimable"
        );

        let response = AsyncJobRecord {
            model: None,
            ..job(owner, AsyncJobKind::BackgroundResponse, "job_1")
        };
        store.record_created(video.clone()).await?;
        store.record_created(response.clone()).await?;
        // The first creation wins, so a later observer cannot take over the cost.
        store
            .record_created(AsyncJobRecord {
                principal_id: "principal-b".to_owned(),
                ..video.clone()
            })
            .await?;

        for key in [
            AsyncJobKey {
                upstream_id: other,
                ..video.key.clone()
            },
            AsyncJobKey {
                job_id: "job_2".to_owned(),
                ..video.key.clone()
            },
            AsyncJobKey {
                provider: Provider::Openai,
                ..video.key.clone()
            },
        ] {
            ensure!(
                store.try_settle(&key, 1).await? == AsyncJobSettlement::NotRecorded,
                "{key:?}"
            );
        }
        for record in [video, response] {
            ensure!(
                store.try_settle(&record.key, 2).await?
                    == AsyncJobSettlement::Claimed(record.clone())
            );
        }
        Ok(())
    })
    .await
}

pub async fn settlements_survive_restart<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    let fixture = backend.create_fixture().await?;
    let result = async {
        let storage = backend.open(&fixture).await?;
        let upstream_id = create_upstream(&storage, "settlement-restart").await?;
        let record = job(upstream_id, AsyncJobKind::BackgroundResponse, "resp_1");
        storage.record_created(record.clone()).await?;

        let restarted = backend.open_independent(&fixture).await?;
        ensure!(
            restarted.try_settle(&record.key, 1).await?
                == AsyncJobSettlement::Claimed(record.clone())
        );
        ensure!(storage.try_settle(&record.key, 2).await? == AsyncJobSettlement::AlreadySettled);
        Ok(())
    }
    .await;
    backend.teardown(fixture).await?;
    result
}

pub async fn prune_removes_only_expired_jobs_in_batches<B>(backend: Arc<B>) -> Result<()>
where
    B: ConformanceBackend,
{
    with_conformance_fixture(backend, |storage| async move {
        const CUTOFF: i64 = 100;
        let store = storage.as_ref();
        let upstream_id = create_upstream(store, "settlement-prune").await?;
        let created = |job_id: &str, created_at_unix_secs| AsyncJobRecord {
            created_at_unix_secs,
            ..job(upstream_id, AsyncJobKind::Video, job_id)
        };
        let settled = created("settled", CUTOFF - 3);
        let abandoned = created("abandoned", CUTOFF - 2);
        let expired = created("expired", CUTOFF - 1);
        let retained = created("retained", CUTOFF);
        for record in [&retained, &expired, &abandoned, &settled] {
            store.record_created(record.clone()).await?;
        }
        ensure!(
            store.try_settle(&settled.key, CUTOFF).await?
                == AsyncJobSettlement::Claimed(settled.clone())
        );

        ensure!(store.prune_async_jobs_created_before(CUTOFF, 0).await? == 0);
        ensure!(store.prune_async_jobs_created_before(CUTOFF, 2).await? == 2);
        // The oldest jobs go first, settled or not.
        for pruned in [&settled, &abandoned] {
            ensure!(
                store.try_settle(&pruned.key, CUTOFF).await? == AsyncJobSettlement::NotRecorded
            );
        }
        ensure!(
            store.try_settle(&expired.key, CUTOFF).await?
                == AsyncJobSettlement::Claimed(expired.clone())
        );

        ensure!(store.prune_async_jobs_created_before(CUTOFF, 2).await? == 1);
        ensure!(store.prune_async_jobs_created_before(CUTOFF, 2).await? == 0);
        ensure!(
            store.try_settle(&retained.key, CUTOFF).await?
                == AsyncJobSettlement::Claimed(retained.clone())
        );
        Ok(())
    })
    .await
}

fn job(upstream_id: UpstreamRecordId, kind: AsyncJobKind, job_id: &str) -> AsyncJobRecord {
    AsyncJobRecord {
        key: AsyncJobKey {
            provider: Provider::Muse,
            upstream_id,
            kind,
            job_id: job_id.to_owned(),
        },
        principal_id: "principal-a".to_owned(),
        model: Some("muse-video".to_owned()),
        create_request_id: format!("create-{job_id}"),
        created_at_unix_secs: 42,
    }
}

async fn create_upstream<S>(store: &S, name: &str) -> Result<UpstreamRecordId>
where
    S: UpstreamStore + ?Sized,
{
    Ok(store
        .create(UpstreamCreate {
            id: Uuid::new_v4(),
            name: name.to_owned(),
            kind: UpstreamKind::MuseApiKey,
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
        .id)
}
