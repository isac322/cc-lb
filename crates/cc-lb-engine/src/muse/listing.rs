//! Muse list routes return every resource of the upstream account. The proxy
//! shares one account between principals, so each principal sees only what it
//! created.

use std::collections::HashSet;

use bytes::Bytes;
use cc_lb_storage_api::{UpstreamAffinityKey, UpstreamAffinityKind, UpstreamAffinityStore};
use http::Method;
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::provider_capability::ProviderCapability;

/// Keys resolved per store call. File pages hold up to 10,000 entries.
const OWNERSHIP_BATCH: usize = 500;

/// Resource kind enumerated by an account-wide list route.
pub(crate) fn listed_kind(
    capability: ProviderCapability,
    method: &Method,
    path: &str,
) -> Option<UpstreamAffinityKind> {
    if method != Method::GET {
        return None;
    }
    match (capability, path) {
        (ProviderCapability::MuseFiles, "/v1/files") => Some(UpstreamAffinityKind::MuseFileId),
        (ProviderCapability::MuseVideoResource, "/v1/videos") => {
            Some(UpstreamAffinityKind::MuseVideoId)
        }
        (ProviderCapability::MuseContainers, "/v1/containers") => {
            Some(UpstreamAffinityKind::MuseContainerId)
        }
        (ProviderCapability::Muse3dJob, "/v1/3d") => Some(UpstreamAffinityKind::Muse3dJobId),
        _ => None,
    }
}

pub(crate) struct Owner<'a> {
    pub(crate) principal_id: &'a str,
    pub(crate) upstream_id: Uuid,
    pub(crate) now_unix_secs: u64,
    pub(crate) ttl_secs: u64,
}

/// Removes resources the principal does not own. `None` means ownership could
/// not be decided, and the page must not be relayed.
///
/// `has_more` and the opaque `cursor` are kept so pagination continues.
/// `first_id` and `last_id` name real resources, so they are taken from the
/// entries that remain.
pub(crate) async fn owned_page(
    store: &dyn UpstreamAffinityStore,
    owner: Owner<'_>,
    kind: UpstreamAffinityKind,
    mut page: Value,
) -> Option<Bytes> {
    let object = page.as_object_mut()?;
    let entries = object.get_mut("data")?.as_array_mut()?;
    let digest = |entry: &Value| -> Option<[u8; 32]> {
        Some(Sha256::digest(entry.get("id")?.as_str()?).into())
    };
    let keys = entries
        .iter()
        .filter_map(digest)
        .map(|value_sha256| UpstreamAffinityKey {
            principal_id: owner.principal_id.to_owned(),
            provider: cc_lb_domain::Provider::Muse.as_str().to_owned(),
            kind,
            value_sha256,
        })
        .collect::<Vec<_>>();
    let mut owned = HashSet::with_capacity(keys.len());
    for batch in keys.chunks(OWNERSHIP_BATCH) {
        let bindings = store
            .resolve_upstream_affinities(batch, owner.now_unix_secs, owner.ttl_secs)
            .await
            .ok()?;
        owned.extend(
            bindings
                .into_iter()
                .filter(|binding| binding.upstream_id == owner.upstream_id)
                .map(|binding| binding.key.value_sha256),
        );
    }
    entries.retain(|entry| digest(entry).is_some_and(|digest| owned.contains(&digest)));
    let edge = |entry: Option<&Value>| {
        entry
            .and_then(|entry| entry.get("id"))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let (first, last) = (edge(entries.first()), edge(entries.last()));
    for (name, id) in [("first_id", first), ("last_id", last)] {
        if let Some(slot) = object.get_mut(name) {
            *slot = id;
        }
    }
    serde_json::to_vec(&page).ok().map(Bytes::from)
}
