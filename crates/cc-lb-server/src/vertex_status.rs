use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use cc_lb_credential_runtime::{
    CredentialMinter, FailurePolicy, MintError, MintedCredential, RefreshPolicy,
};
use cc_lb_domain::CredentialMode;
use cc_lb_storage_api::{
    StorageError, UpstreamRecord, UpstreamStatusUpdate, UpstreamStore,
    credential_failure_is_terminal_for_mode,
};
use cc_lb_upstream::{CoarseMintError, DynamicCredentialSource, MintedBearer};
use parking_lot::Mutex;
use uuid::Uuid;

const STATUS_RETRY_INTERVAL: Duration = Duration::from_secs(30);

pub(crate) fn wif_requires_reconfiguration(record: &UpstreamRecord) -> bool {
    record.credential_mode == CredentialMode::Wif
        && credential_failure_is_terminal_for_mode(
            record.kind,
            record.credential_mode,
            record.last_apply_error.as_deref(),
        )
}

/// Persists terminal dynamic credential failures without making request
/// signing wait on storage.
#[derive(Clone)]
pub(crate) struct VertexStatusSink {
    store: Arc<dyn UpstreamStore>,
    state: Arc<Mutex<VertexStatusWriteState>>,
}

#[derive(Default)]
struct VertexStatusWriteState {
    in_flight: HashSet<(Uuid, u64)>,
    last_written: HashMap<Uuid, (u64, Instant)>,
}

struct InFlightGuard {
    key: (Uuid, u64),
    state: Arc<Mutex<VertexStatusWriteState>>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.state.lock().in_flight.remove(&self.key);
    }
}

impl VertexStatusSink {
    pub(crate) fn new(store: Arc<dyn UpstreamStore>) -> Self {
        Self {
            store,
            state: Arc::new(Mutex::new(VertexStatusWriteState::default())),
        }
    }

    pub(crate) fn record_terminal(
        &self,
        upstream_id: Uuid,
        expected_revision: u64,
        reason: &'static str,
    ) {
        if let Some(guard) = self.begin_write(upstream_id, expected_revision) {
            let sink = self.clone();
            tokio::spawn(async move { sink.write_terminal(guard, reason).await });
        }
    }

    pub(crate) async fn report_wif_mint_error(&self, record: &UpstreamRecord, error: MintError) {
        if let Some(reason) = error.terminal_reason_with(FailurePolicy::Wif)
            && let Some(guard) = self.begin_write(record.id, record.revision)
        {
            self.write_terminal(guard, reason).await;
        }
    }

    fn begin_write(&self, id: Uuid, revision: u64) -> Option<InFlightGuard> {
        let key = (id, revision);
        let mut state = self.state.lock();
        if state
            .last_written
            .get(&id)
            .is_some_and(|&(written_revision, at)| {
                written_revision > revision
                    || (written_revision == revision && at.elapsed() < STATUS_RETRY_INTERVAL)
            })
            || !state.in_flight.insert(key)
        {
            return None;
        }
        Some(InFlightGuard {
            key,
            state: self.state.clone(),
        })
    }

    async fn write_terminal(&self, guard: InFlightGuard, reason: &'static str) {
        let (upstream_id, expected_revision) = guard.key;
        let result = self
            .store
            .set_status(
                upstream_id,
                UpstreamStatusUpdate {
                    last_apply_error: Some(Some(reason.to_owned())),
                    expected_spec_revision: Some(expected_revision),
                    ..Default::default()
                },
            )
            .await;
        match result {
            Ok(()) => {
                let mut state = self.state.lock();
                let now = Instant::now();
                state
                    .last_written
                    .entry(upstream_id)
                    .and_modify(|at| {
                        if at.0 <= expected_revision {
                            *at = (expected_revision, now);
                        }
                    })
                    .or_insert((expected_revision, now));
            }
            Err(StorageError::Conflict { .. }) => {}
            Err(error) => {
                tracing::warn!(upstream_id = %upstream_id, %error, "terminal credential status write failed");
            }
        }
        drop(guard);
    }
}

/// The cache can mint in the background while returning an existing token.
/// Report the mint result here instead of waiting for another caller to see it.
pub(crate) struct ReportingWifMinter<M> {
    minter: M,
    sink: VertexStatusSink,
    upstream_id: Uuid,
    expected_revision: u64,
}

impl<M> ReportingWifMinter<M> {
    pub(crate) fn new(
        minter: M,
        sink: VertexStatusSink,
        upstream_id: Uuid,
        expected_revision: u64,
    ) -> Self {
        Self {
            minter,
            sink,
            upstream_id,
            expected_revision,
        }
    }
}

impl<M: CredentialMinter> std::fmt::Debug for ReportingWifMinter<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.minter.fmt(f)
    }
}

#[async_trait]
impl<M: CredentialMinter> CredentialMinter for ReportingWifMinter<M> {
    async fn mint(&self) -> Result<MintedCredential, MintError> {
        let result = self.minter.mint().await;
        if let Err(error) = result
            && let Some(reason) = error.terminal_reason_with(FailurePolicy::Wif)
        {
            self.sink
                .record_terminal(self.upstream_id, self.expected_revision, reason);
        }
        result
    }

    fn metric_provider(&self) -> &'static str {
        self.minter.metric_provider()
    }

    fn metric_auth_kind(&self) -> &'static str {
        self.minter.metric_auth_kind()
    }

    fn quota_project(&self) -> Option<&str> {
        self.minter.quota_project()
    }

    fn failure_policy(&self) -> FailurePolicy {
        self.minter.failure_policy()
    }

    fn refresh_policy(&self) -> RefreshPolicy {
        self.minter.refresh_policy()
    }
}

pub(crate) struct ReportingCredentialSource {
    source: Arc<dyn DynamicCredentialSource>,
    sink: VertexStatusSink,
    upstream_id: Uuid,
    expected_revision: u64,
}

impl ReportingCredentialSource {
    pub(crate) fn new(
        source: Arc<dyn DynamicCredentialSource>,
        sink: VertexStatusSink,
        upstream_id: Uuid,
        expected_revision: u64,
    ) -> Arc<Self> {
        Arc::new(Self {
            source,
            sink,
            upstream_id,
            expected_revision,
        })
    }
}

#[async_trait]
impl DynamicCredentialSource for ReportingCredentialSource {
    async fn credential(&self) -> Result<MintedBearer, CoarseMintError> {
        match self.source.credential().await {
            Ok(token) => Ok(token),
            Err(error) => {
                if let CoarseMintError::Terminal { reason } = error {
                    self.sink
                        .record_terminal(self.upstream_id, self.expected_revision, reason);
                }
                Err(error)
            }
        }
    }

    fn invalidate_if_current(&self, token_id: u64) -> bool {
        self.source.invalidate_if_current(token_id)
    }

    fn quota_project(&self) -> Option<&str> {
        self.source.quota_project()
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> Cow<'a, str> {
        self.source.scrub_secrets(text)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use cc_lb_clock::{ClockHandle, TestClock};
    use cc_lb_credential_runtime::{
        CachedCredentialSource, CredentialMinter, FailurePolicy, MintError, MintedCredential,
    };
    use cc_lb_storage_api::{
        StorageError, StorageResult, UpstreamCreate, UpstreamRecord, UpstreamStatusUpdate,
        UpstreamStore, UpstreamUpdate,
    };
    use parking_lot::Mutex;
    use tokio::sync::Notify;
    use uuid::Uuid;

    use super::{ReportingWifMinter, VertexStatusSink};

    #[derive(Default)]
    struct FlakyStatusStore {
        fail_writes: AtomicBool,
        calls: AtomicUsize,
        done_notify: Notify,
        status: Mutex<Option<UpstreamStatusUpdate>>,
    }

    #[async_trait]
    impl UpstreamStore for FlakyStatusStore {
        async fn create(&self, _create: UpstreamCreate) -> StorageResult<UpstreamRecord> {
            unimplemented!()
        }
        async fn get_by_id(&self, _id: Uuid) -> StorageResult<Option<UpstreamRecord>> {
            unimplemented!()
        }
        async fn get_by_name(&self, _name: &str) -> StorageResult<Option<UpstreamRecord>> {
            unimplemented!()
        }
        async fn list(
            &self,
            _after: Option<cc_lb_storage_api::UpstreamRecordId>,
            _limit: usize,
        ) -> StorageResult<Vec<UpstreamRecord>> {
            unimplemented!()
        }
        async fn update(
            &self,
            _id: Uuid,
            _expected_revision: u64,
            _update: UpstreamUpdate,
        ) -> StorageResult<UpstreamRecord> {
            unimplemented!()
        }
        async fn set_status(&self, _id: Uuid, status: UpstreamStatusUpdate) -> StorageResult<()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let fail = self.fail_writes.load(Ordering::SeqCst);
            if !fail {
                *self.status.lock() = Some(status);
            }
            self.done_notify.notify_one();
            if fail {
                Err(StorageError::Unavailable {
                    message: "transient".to_owned(),
                })
            } else {
                Ok(())
            }
        }
        async fn store_oauth_tokens(
            &self,
            _id: Uuid,
            _expected_revision: u64,
            _tokens: cc_lb_aead::EncryptedOAuthTokens,
            _never_refresh: bool,
        ) -> StorageResult<UpstreamRecord> {
            unimplemented!()
        }
        async fn complete_refresh(
            &self,
            _id: Uuid,
            _holder: Uuid,
            _tokens: cc_lb_aead::EncryptedOAuthTokens,
        ) -> StorageResult<UpstreamRecord> {
            unimplemented!()
        }
        async fn set_last_apply_error(
            &self,
            _id: Uuid,
            _error: Option<String>,
        ) -> StorageResult<()> {
            unimplemented!()
        }
        async fn soft_delete(&self, _id: Uuid, _expected_revision: u64) -> StorageResult<()> {
            unimplemented!()
        }
        async fn hard_delete(&self, _id: Uuid) -> StorageResult<()> {
            unimplemented!()
        }
        async fn clear_warmup_dialect_plugin(
            &self,
            _id: Uuid,
            _expected_revision: u64,
        ) -> StorageResult<Option<UpstreamRecord>> {
            unimplemented!()
        }
    }

    #[tokio::test]
    async fn vertex_status_sink_only_sets_cooldown_after_successful_write() {
        let store = Arc::new(FlakyStatusStore {
            fail_writes: AtomicBool::new(true),
            ..Default::default()
        });
        let sink = VertexStatusSink::new(store.clone());
        let id = Uuid::new_v4();

        let first = sink.begin_write(id, 1).unwrap();
        sink.write_terminal(first, "invalid_grant").await;
        store.fail_writes.store(false, Ordering::SeqCst);
        let retry = sink
            .begin_write(id, 1)
            .expect("failed write can be retried");
        sink.write_terminal(retry, "invalid_grant").await;
        assert!(sink.begin_write(id, 1).is_none());

        let after_recheck = sink
            .begin_write(id, 3)
            .expect("new revision has no cooldown");
        sink.write_terminal(after_recheck, "invalid_grant").await;
        assert_eq!(store.calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            store.status.lock().as_ref().unwrap().expected_spec_revision,
            Some(3)
        );
    }

    #[derive(Debug, Default)]
    struct SoftRefreshMinter(AtomicUsize);

    #[async_trait]
    impl CredentialMinter for SoftRefreshMinter {
        async fn mint(&self) -> Result<MintedCredential, MintError> {
            if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                return Ok(MintedCredential {
                    secret: zeroize::Zeroizing::new("synthetic-bearer".to_owned()),
                    expires_at_unix: 1600,
                    quota_project: None,
                    anthropic_grant: None,
                });
            }
            Err(MintError::UnauthorizedClient)
        }

        fn metric_provider(&self) -> &'static str {
            "anthropic"
        }

        fn metric_auth_kind(&self) -> &'static str {
            "wif"
        }

        fn failure_policy(&self) -> FailurePolicy {
            FailurePolicy::Wif
        }
    }

    #[tokio::test]
    async fn wif_soft_refresh_persists_terminal_failure_without_a_followup_request() {
        let store = Arc::new(FlakyStatusStore::default());
        let clock = Arc::new(TestClock::new_at_secs(1000));
        let clock_handle: ClockHandle = clock.clone();
        let source = CachedCredentialSource::new(
            Arc::new(ReportingWifMinter::new(
                SoftRefreshMinter::default(),
                VertexStatusSink::new(store.clone()),
                Uuid::new_v4(),
                12,
            )),
            clock_handle,
        );
        let initial = source.bearer().await.unwrap();
        clock.advance_secs(400);
        assert_eq!(source.bearer().await.unwrap().id(), initial.id());
        tokio::time::timeout(Duration::from_secs(2), store.done_notify.notified())
            .await
            .expect("terminal status written by soft refresh");
        let status = store.status.lock().take().unwrap();
        assert_eq!(status.expected_spec_revision, Some(12));
        assert_eq!(
            status.last_apply_error.flatten().as_deref(),
            Some("wif_reconfiguration_required")
        );
    }
}
