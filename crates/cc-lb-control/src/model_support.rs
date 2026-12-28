//! Credential-bound routing evidence. Only normalized catalog facts and key ACLs
//! cross replicas. Token grants and request failures stay with their credential.
mod catalog;
mod location;

use std::collections::HashMap;
use std::sync::Arc;

use cc_lb_storage_api::{
    CredentialMode, MetaStore, StorageError, StorageResult, UpstreamKind, UpstreamRecord,
};
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::codex_model_catalog::DEFAULT_CODEX_MODEL_CATALOG_REFRESH_INTERVAL_SECS as TTL;
use catalog::Catalog;
use location::LocationEvidence;
pub use location::{
    ListedModel, LocationOperation, LocationSupport, VertexListing, parse_vertex_catalog,
};

const PREFIX: &str = "model_support_v1:";

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Support {
    Supported,
    Unsupported,
    Unknown,
}

#[derive(Default, Serialize, Deserialize)]
struct Snapshot {
    revision: u64,
    generation: u64,
    owner_epoch: u64,
    catalog: Option<(u64, Catalog)>,
    acl: Option<(u64, KeyAccess)>,
    #[serde(skip)]
    rejected: HashMap<(String, String), u64>,
    #[serde(default)]
    locations: LocationEvidence,
}

#[derive(Serialize, Deserialize)]
struct KeyAccess {
    blocked: bool,
    models: Vec<String>,
    has_endpoint: bool,
}

impl Snapshot {
    fn binding(&self) -> (u64, u64, u64) {
        (self.revision, self.generation, self.owner_epoch)
    }
    fn newest(&self) -> u64 {
        self.catalog
            .as_ref()
            .map_or(0, |v| v.0)
            .max(self.acl.as_ref().map_or(0, |v| v.0))
            .max(self.locations.newest())
    }
}

fn binding(record: &UpstreamRecord) -> (u64, u64, u64) {
    (
        record.revision,
        record.oauth_token_generation,
        record.owner_epoch,
    )
}

struct Grant {
    expires: u64,
    scope: cc_lb_domain::InferenceScope,
}

/// A mint updates only the source that requested it. The next source gets
/// a different slot even if it was rebuilt at the same credential revision.
#[derive(Clone)]
pub struct GrantSource {
    auth_revision: u64,
    kind: UpstreamKind,
    current: Arc<arc_swap::ArcSwapOption<Grant>>,
}

impl GrantSource {
    pub fn observe(&self, scopes: &[String], expires: u64) {
        self.current.store(
            cc_lb_domain::InferenceScope::from_grant(self.kind, scopes)
                .map(|scope| Arc::new(Grant { expires, scope })),
        );
    }
}

#[derive(Default)]
pub struct ModelSupport {
    entries: DashMap<Uuid, Snapshot>,
    // The bearer cache survives a rename but is replaced on reauthorization.
    grants: DashMap<Uuid, GrantSource>,
}

impl ModelSupport {
    fn update(&self, record: &UpstreamRecord, apply: impl FnOnce(&mut Snapshot)) {
        let mut slot = self.entries.entry(record.id).or_default();
        if slot.binding() > binding(record) {
            return;
        }
        if slot.binding() != binding(record) {
            *slot = Snapshot {
                revision: record.revision,
                generation: record.oauth_token_generation,
                owner_epoch: record.owner_epoch,
                ..Default::default()
            };
        }
        apply(&mut slot);
    }

    pub fn observe_catalog(&self, record: &UpstreamRecord, body: &Value, now: u64) {
        if let Some(catalog) = Catalog::parse(record.kind, body) {
            self.update(record, |slot| {
                if slot.catalog.as_ref().is_none_or(|v| v.0 <= now) {
                    slot.catalog = Some((now, catalog));
                }
            });
        }
    }

    /// Signing can mint a new WIF token after routing has already completed.
    pub fn scope_denies(&self, record: &UpstreamRecord, path: &str, now: u64) -> bool {
        record.credential_mode == CredentialMode::Wif
            && self.grants.get(&record.id).is_some_and(|source| {
                source.auth_revision == record.wif_auth_revision
                    && source
                        .current
                        .load()
                        .as_ref()
                        .is_some_and(|grant| grant.expires > now && grant.scope.denies(path))
            })
    }

    pub fn register_grant_source(&self, record: &UpstreamRecord) -> GrantSource {
        let source = GrantSource {
            auth_revision: record.wif_auth_revision,
            kind: record.kind,
            current: Arc::default(),
        };
        self.grants
            .entry(record.id)
            .and_modify(|current| {
                if current.auth_revision <= source.auth_revision {
                    *current = source.clone();
                }
            })
            .or_insert_with(|| source.clone());
        source
    }

    pub fn observe_xai_acl(&self, record: &UpstreamRecord, body: &Value, now: u64) {
        if record.kind != UpstreamKind::XaiApiKey {
            return;
        }
        let Some(acls) = body.get("acls").and_then(Value::as_array) else {
            return;
        };
        let mut models = Vec::new();
        let mut has_endpoint = false;
        for value in acls {
            let Some(acl) = value.as_str().filter(|s| s.len() <= 256) else {
                return;
            };
            if let Some(model) = acl.strip_prefix("api-key:model:") {
                if model.is_empty() {
                    return;
                }
                models.push(model.to_owned());
            } else if acl.starts_with("api-key:endpoint:") {
                has_endpoint = true;
            } else {
                return;
            }
        }
        let blocked = ["team_blocked", "api_key_blocked", "api_key_disabled"]
            .iter()
            .any(|key| body[*key] == true);
        self.update(record, |slot| {
            if slot.acl.as_ref().is_none_or(|v| v.0 <= now) {
                slot.acl = Some((
                    now,
                    KeyAccess {
                        blocked,
                        models,
                        has_endpoint,
                    },
                ));
            }
        });
    }

    /// Only explicit upstream model errors qualify. A generic 4xx, tool error,
    /// rate limit, or unknown resource must never remove the whole model.
    pub fn observe_error(
        &self,
        record: &UpstreamRecord,
        model: &str,
        path: &str,
        error: &Value,
        now: u64,
    ) {
        if model.is_empty()
            || model.len() > 256
            || path.len() > 256
            || !matches!(
                error.get("code").and_then(Value::as_str),
                Some("model_not_found" | "unsupported_model" | "model_not_supported")
            )
            || error
                .get("param")
                .is_some_and(|p| !p.is_null() && p != "model")
        {
            return;
        }
        self.update(record, |slot| {
            slot.rejected.retain(|_, expires| *expires > now);
            if slot.rejected.len() < 128 {
                slot.rejected
                    .insert((model.to_owned(), path.to_owned()), now.saturating_add(TTL));
            }
        });
    }

    /// None indicates a cold or stale catalog. Do not switch billing paths
    /// just because discovery failed.
    pub fn assess(
        &self,
        record: &UpstreamRecord,
        model: &str,
        path: &str,
        body: Option<&Value>,
        now: u64,
    ) -> Option<Support> {
        if self.scope_denies(record, path, now) {
            return Some(Support::Unsupported);
        }
        let slot = self.entries.get(&record.id)?;
        if slot.binding() != binding(record) {
            return None;
        }
        if slot
            .rejected
            .iter()
            .any(|((m, p), expiry)| *expiry > now && m == model && p == path)
        {
            return Some(Support::Unsupported);
        }
        if let Some((at, acl)) = &slot.acl
            && now.saturating_sub(*at) < TTL
            && (acl.blocked
                || !acl.has_endpoint
                || (!model.is_empty()
                    && !acl.models.iter().any(|m| {
                        m == "*"
                            || m == model
                            || slot.catalog.as_ref().is_some_and(|(at, catalog)| {
                                now.saturating_sub(*at) < TTL && catalog.same_model(m, model)
                            })
                    })))
        {
            return Some(Support::Unsupported);
        }
        match &slot.catalog {
            Some((at, catalog)) if now.saturating_sub(*at) < TTL => {
                Some(catalog.assess(model, path, body))
            }
            _ => None,
        }
    }

    pub fn codex_entry(entry: &Value, path: &str, body: Option<&Value>) -> Support {
        Catalog::assess_codex_entry(entry, path, body)
    }
}

pub async fn persist(
    store: &dyn MetaStore,
    record: &UpstreamRecord,
    support: &ModelSupport,
) -> StorageResult<()> {
    let (at, data) = {
        let Some(slot) = support.entries.get(&record.id) else {
            return Ok(());
        };
        if slot.binding() != binding(record) || slot.newest() == 0 {
            return Ok(());
        }
        (
            slot.newest(),
            serde_json::to_string(slot.value()).map_err(|_| StorageError::Fatal {
                message: "cannot encode model catalog".into(),
            })?,
        )
    };
    let key = format!("{PREFIX}{}", record.id);
    let previous = store.get_meta_value(&key).await?;
    if let Some(old) = previous
        .as_deref()
        .and_then(|s| serde_json::from_str::<Snapshot>(s).ok())
        && (old.binding(), old.newest()) > (binding(record), at)
    {
        return Ok(());
    }
    store
        .compare_and_put_meta_value(&key, previous.as_deref(), &data)
        .await?;
    Ok(())
}

pub async fn restore(store: &dyn MetaStore, records: &[UpstreamRecord], support: &ModelSupport) {
    let live: HashMap<_, _> = records
        .iter()
        .filter(|r| r.enabled && r.deleted_at_unix_secs.is_none())
        .map(|r| (r.id, r))
        .collect();
    support.entries.retain(|id, _| live.contains_key(id));
    support.grants.retain(|id, _| live.contains_key(id));
    if live.is_empty() {
        return;
    }
    let mut cursor = None;
    loop {
        let Ok(page) = store
            .list_meta_values_by_prefix(PREFIX, cursor.as_deref(), 128)
            .await
        else {
            return;
        };
        let done = page.len() < 128;
        cursor = page.last().map(|(key, _)| key.clone());
        for (key, data) in page {
            let Some(record) = key
                .strip_prefix(PREFIX)
                .and_then(|s| Uuid::parse_str(s).ok())
                .and_then(|id| live.get(&id))
            else {
                continue;
            };
            let Ok(snapshot) = serde_json::from_str::<Snapshot>(&data) else {
                continue;
            };
            if snapshot.binding() != binding(record) {
                continue;
            }
            support.update(record, |slot| {
                if snapshot.catalog.as_ref().map(|v| v.0) > slot.catalog.as_ref().map(|v| v.0) {
                    slot.catalog = snapshot.catalog;
                }
                if snapshot.acl.as_ref().map(|v| v.0) > slot.acl.as_ref().map(|v| v.0) {
                    slot.acl = snapshot.acl;
                }
                slot.locations.merge_catalogs(snapshot.locations);
            });
        }
        if done {
            break;
        }
    }
}
