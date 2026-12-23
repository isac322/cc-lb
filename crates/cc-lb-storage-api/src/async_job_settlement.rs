use async_trait::async_trait;
use cc_lb_domain::Provider;

use crate::{StorageResult, UpstreamRecordId};

/// Provider job whose usage is only known after the creating request finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncJobKind {
    Video,
    BackgroundResponse,
}

impl AsyncJobKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::BackgroundResponse => "background_response",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsyncJobKey {
    pub provider: Provider,
    pub upstream_id: UpstreamRecordId,
    pub kind: AsyncJobKind,
    pub job_id: String,
}

/// The creating request, to which the job's cost is attributed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsyncJobRecord {
    pub key: AsyncJobKey,
    pub principal_id: String,
    pub model: Option<String>,
    pub create_request_id: String,
    pub created_at_unix_secs: i64,
}

/// What a settlement attempt found in the ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AsyncJobSettlement {
    /// This caller settled the job and must record its cost.
    Claimed(AsyncJobRecord),
    /// Another caller already settled the job.
    AlreadySettled,
    /// The job has no creation record. One may still arrive, because recording
    /// a creation does not delay the response that names the job.
    NotRecorded,
}

/// Ensures the cost of an asynchronous job is recorded exactly once, no matter
/// how many requests observe its terminal usage.
#[async_trait]
pub trait AsyncJobSettlementStore: Send + Sync + 'static {
    /// Records an unsettled job. A job that is already known is left untouched,
    /// so a repeated creation observation cannot reopen a settled job.
    async fn record_created(&self, record: AsyncJobRecord) -> StorageResult<()>;

    /// Atomically claims settlement. Exactly one caller receives the creation
    /// record. An unrecorded job stays claimable once its creation is recorded.
    async fn try_settle(
        &self,
        key: &AsyncJobKey,
        settled_at_unix_secs: i64,
    ) -> StorageResult<AsyncJobSettlement>;

    /// Deletes up to `batch_size` jobs created before the cutoff, oldest first,
    /// whether or not they settled. Returns the number of deleted jobs.
    async fn prune_async_jobs_created_before(
        &self,
        cutoff_unix_secs: i64,
        batch_size: usize,
    ) -> StorageResult<u64>;
}
