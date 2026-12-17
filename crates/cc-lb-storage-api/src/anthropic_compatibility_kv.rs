use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{StorageResult, UpstreamRecord};

pub const CODEX_MODEL_CATALOG_META_PREFIX: &str = "codex_model_catalog_v1:";

pub fn codex_model_catalog_meta_key(upstream_id: Uuid) -> String {
    format!("{CODEX_MODEL_CATALOG_META_PREFIX}{upstream_id}")
}

/// Fallback revision for stores without native durable tuple identities.
pub fn codex_catalog_value_revision(value: &str) -> String {
    blake3::hash(value.as_bytes()).to_hex().to_string()
}

/// A slot that changed since the given backend revision. No revision means
/// the durable row was removed. A revision without a value means corrupt data.
#[derive(Debug, PartialEq, Eq)]
pub struct CodexCatalogChange {
    pub upstream_id: Uuid,
    pub revision: Option<String>,
    pub value: Option<String>,
}

pub struct CodexCatalogWrite<'a> {
    pub upstream: &'a UpstreamRecord,
    pub reset_epoch_key: &'a str,
    pub reset_epoch: Option<Uuid>,
    pub account_id: Option<&'a str>,
    pub source_url: &'a str,
    pub observed_at_unix_millis: u64,
    pub value: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibilityKvRecord {
    pub key: String,
    pub value: String,
    pub last_updated_at_unix_secs: u64,
    pub last_attempt_at_unix_secs: u64,
    pub last_error: Option<String>,
    pub source_url: Option<String>,
}

#[async_trait]
pub trait AnthropicCompatibilityKvStore: Send + Sync {
    async fn put_compatibility_kv_value(
        &self,
        key: &str,
        value: &str,
        observed_at_unix_secs: u64,
        source_url: Option<&str>,
    ) -> StorageResult<()>;

    async fn put_compatibility_kv_failure(
        &self,
        key: &str,
        attempted_at_unix_secs: u64,
        error: &str,
    ) -> StorageResult<()>;

    async fn get_compatibility_kv(&self, key: &str)
    -> StorageResult<Option<CompatibilityKvRecord>>;

    /// Publishes a catalog only if the observation still owns its account,
    /// destination and reset epoch. `false` means no durable change.
    async fn put_codex_catalog(&self, write: &CodexCatalogWrite<'_>) -> StorageResult<bool>;

    /// Returns only changed slots, with the version and value from one read.
    async fn read_codex_catalog_changes(
        &self,
        known: &[(Uuid, Option<String>)],
    ) -> StorageResult<Vec<CodexCatalogChange>> {
        let mut changes = Vec::new();
        for (id, previous) in known {
            let row = self
                .get_compatibility_kv(&codex_model_catalog_meta_key(*id))
                .await?;
            let revision = row
                .as_ref()
                .map(|row| codex_catalog_value_revision(&row.value));
            if &revision != previous {
                changes.push(CodexCatalogChange {
                    upstream_id: *id,
                    revision,
                    value: row.map(|row| row.value),
                });
            }
        }
        Ok(changes)
    }
}
