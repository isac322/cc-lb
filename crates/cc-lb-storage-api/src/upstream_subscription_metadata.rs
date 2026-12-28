use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::StorageResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamSubscriptionMetadataRecord {
    pub upstream_id: Uuid,
    pub organization_uuid: Option<String>,
    pub organization_role: Option<String>,
    pub workspace_role: Option<String>,
    pub observed_at_unix_millis: i64,
    pub last_error: Option<String>,
    pub raw_roles: Option<String>,
    /// The Anthropic account this upstream signs in with. Members of one
    /// organization share its metadata row, which keeps the last account read.
    /// `None` until a refresh reads it, and for other providers, which carry
    /// it in the bootstrap. Empty from a new sign-in until a refresh reads the
    /// account: the organization row may then name the previous one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_email: Option<String>,
    pub raw_bootstrap: Option<String>,
}

/// Inputs for deriving an inventory plan and account email. Bootstrap is used
/// for account binding and must not be serialized in the inventory response.
pub struct UpstreamSubscriptionPlanInputs {
    pub upstream_id: Uuid,
    pub organization_type: Option<String>,
    pub rate_limit_tier: Option<String>,
    /// Anthropic only; other providers carry it in the bootstrap. The
    /// upstream's own email, or its organization's while its own was never read
    /// and no other existing upstream belongs to that organization.
    pub account_email: Option<String>,
    pub raw_bootstrap: Option<String>,
}

#[async_trait]
pub trait UpstreamSubscriptionMetadataStore: Send + Sync {
    async fn put_upstream_subscription_metadata(
        &self,
        record: &UpstreamSubscriptionMetadataRecord,
    ) -> StorageResult<()>;

    /// Atomically store an OAuth observation only while the upstream is active,
    /// its token generation matches, and its metadata equals the snapshot read
    /// before enrichment. `None` requires an absent metadata row.
    /// A missing, deleted, or changed upstream/snapshot returns `Ok(false)`.
    async fn compare_and_put_upstream_subscription_metadata(
        &self,
        record: &UpstreamSubscriptionMetadataRecord,
        expected_oauth_token_generation: u64,
        expected_metadata: Option<&UpstreamSubscriptionMetadataRecord>,
    ) -> StorageResult<bool>;

    async fn get_upstream_subscription_metadata(
        &self,
        upstream_id: Uuid,
    ) -> StorageResult<Option<UpstreamSubscriptionMetadataRecord>>;

    async fn list_upstream_subscription_metadata(
        &self,
    ) -> StorageResult<Vec<UpstreamSubscriptionMetadataRecord>>;

    /// Batch plan inputs for the requested inventory page. Anthropic IDs use
    /// organization metadata; the other IDs use credential-bound bootstrap data.
    async fn list_upstream_subscription_plan_inputs(
        &self,
        anthropic_ids: &[Uuid],
        identity_ids: &[Uuid],
    ) -> StorageResult<Vec<UpstreamSubscriptionPlanInputs>>;
}
