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
    /// A Developer API file, named `files/{id}`.
    GeminiFileId,
    /// A custom voice or a voice key.
    GeminiVoice,
    /// A stored Interactions API turn.
    GeminiInteractionId,
    XaiVideoRequest,
    MuseFileId,
    MuseContainerId,
    MuseVideoId,
    #[serde(rename = "muse_3d_job_id")]
    Muse3dJobId,
}

impl UpstreamAffinityKey {
    /// Whether the binding is valid only at the owner epoch it was created in.
    pub fn is_owner_epoch_fenced(&self) -> bool {
        matches!(
            self.kind,
            UpstreamAffinityKind::GeminiCachedContent
                | UpstreamAffinityKind::GeminiFileId
                | UpstreamAffinityKind::GeminiVoice
                | UpstreamAffinityKind::GeminiInteractionId
        ) || self.provider == "muse"
    }
}

impl UpstreamAffinityKind {
    pub const ALL: [Self; 16] = [
        Self::AnthropicWebSearchEncryptedContent,
        Self::AnthropicFileId,
        Self::AnthropicContainerId,
        Self::OpenaiResponseId,
        Self::OpenaiConversationId,
        Self::OpenaiRealtimeCall,
        Self::GeminiCachedContent,
        Self::GeminiLiveHandle,
        Self::GeminiFileId,
        Self::GeminiVoice,
        Self::GeminiInteractionId,
        Self::XaiVideoRequest,
        Self::MuseFileId,
        Self::MuseContainerId,
        Self::MuseVideoId,
        Self::Muse3dJobId,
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
            Self::GeminiFileId => "gemini_file_id",
            Self::GeminiVoice => "gemini_voice",
            Self::GeminiInteractionId => "gemini_interaction_id",
            Self::XaiVideoRequest => "xai_video_request",
            Self::MuseFileId => "muse_file_id",
            Self::MuseContainerId => "muse_container_id",
            Self::MuseVideoId => "muse_video_id",
            Self::Muse3dJobId => "muse_3d_job_id",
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

    /// Drops the bindings of resources the provider reports as deleted or
    /// missing. Unknown keys are success. Stores without durable state may keep
    /// the default, which leaves the bindings to expire.
    async fn unbind_upstream_affinities(&self, _keys: &[UpstreamAffinityKey]) -> StorageResult<()> {
        Ok(())
    }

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
            assert_eq!(serde_json::to_value(kind).expect("kind serializes"), s);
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
