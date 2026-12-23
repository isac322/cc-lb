use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::{StorageResult, UpstreamRecordId};

/// Provider-owned server state whose follow-up requests must reach the upstream
/// that created or first observed it. Values are stored only as SHA-256 digests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamAffinityKind {
    AnthropicWebSearchEncryptedContent,
    AnthropicFileId,
    AnthropicContainerId,
    OpenaiResponseId,
    OpenaiConversationId,
    OpenaiRealtimeCall,
    GeminiCachedContent,
    /// A Live session resumption handle together with the location that issued it.
    GeminiLiveHandle,
    XaiVideoRequest,
}

impl UpstreamAffinityKind {
    pub const ALL: [Self; 9] = [
        Self::AnthropicWebSearchEncryptedContent,
        Self::AnthropicFileId,
        Self::AnthropicContainerId,
        Self::OpenaiResponseId,
        Self::OpenaiConversationId,
        Self::OpenaiRealtimeCall,
        Self::GeminiCachedContent,
        Self::GeminiLiveHandle,
        Self::XaiVideoRequest,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AnthropicWebSearchEncryptedContent => "anthropic_web_search_encrypted_content",
            Self::AnthropicFileId => "anthropic_file_id",
            Self::AnthropicContainerId => "anthropic_container_id",
            Self::OpenaiResponseId => "openai_response_id",
            Self::OpenaiConversationId => "openai_conversation_id",
            Self::OpenaiRealtimeCall => "openai_realtime_call",
            Self::GeminiCachedContent => "gemini_cached_content",
            Self::GeminiLiveHandle => "gemini_live_handle",
            Self::XaiVideoRequest => "xai_video_request",
        }
    }

    /// Parses the persisted `as_str` form; returns `None` for unknown kinds so
    /// adapters can report corrupted rows.
    pub fn from_storage_str(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UpstreamAffinityKey {
    pub principal_id: String,
    pub provider: String,
    pub kind: UpstreamAffinityKind,
    pub value_sha256: [u8; 32],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamAffinityBinding {
    pub key: UpstreamAffinityKey,
    pub upstream_id: UpstreamRecordId,
    /// Owner identity epoch captured when this binding was created.
    ///
    /// A binding is valid only while this equals the current upstream owner
    /// epoch. `0` preserves compatibility with rows written before epoch
    /// fencing was introduced.
    #[serde(default)]
    pub owner_epoch: u64,
    pub observed_at_unix_secs: u64,
    /// Authoritative expiry when present. Otherwise the configured TTL is
    /// measured from `observed_at_unix_secs`. The binding expires at equality.
    pub expires_at_unix_secs: Option<u64>,
}

#[async_trait]
pub trait UpstreamAffinityStore: Send + Sync + 'static {
    /// Returns an epoch only if the dispatched credential snapshot is still current.
    async fn read_upstream_owner_epoch(
        &self,
        upstream_id: UpstreamRecordId,
        expected_spec_revision: u64,
    ) -> StorageResult<Option<u64>>;

    async fn resolve_upstream_affinities(
        &self,
        keys: &[UpstreamAffinityKey],
        now_unix_secs: u64,
        ttl_secs: u64,
    ) -> StorageResult<Vec<UpstreamAffinityBinding>>;

    /// A refresh of a live binding retains the latest explicit expiry, even
    /// when the new observation does not carry an expiry.
    async fn bind_upstream_affinities(
        &self,
        bindings: &[UpstreamAffinityBinding],
        now_unix_secs: u64,
        ttl_secs: u64,
    ) -> StorageResult<()>;

    async fn purge_expired_upstream_affinities(
        &self,
        now_unix_secs: u64,
        ttl_secs: u64,
        batch_size: usize,
    ) -> StorageResult<u64>;
}

#[cfg(test)]
mod tests {
    use super::UpstreamAffinityKind;

    #[test]
    fn upstream_affinity_kind_all_roundtrips_storage_str() {
        for kind in UpstreamAffinityKind::ALL {
            let s = kind.as_str();
            assert_eq!(UpstreamAffinityKind::from_storage_str(s), Some(kind));
        }
        assert_eq!(
            UpstreamAffinityKind::XaiVideoRequest.as_str(),
            "xai_video_request"
        );
        assert_eq!(
            UpstreamAffinityKind::from_storage_str("xai_video_request"),
            Some(UpstreamAffinityKind::XaiVideoRequest)
        );
    }
}
