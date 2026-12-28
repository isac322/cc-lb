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

/// Pages read past other principals' entries before a list request gives up.
pub(crate) const MAX_SKIPPED_PAGES: usize = 10;

/// Default and largest `limit` of a list that continues from the ID of its last
/// entry. Other lists continue from an opaque cursor that is safe to relay.
const fn id_page_limits(kind: UpstreamAffinityKind) -> Option<(usize, usize)> {
    match kind {
        UpstreamAffinityKind::MuseFileId => Some((10_000, 10_000)),
        UpstreamAffinityKind::MuseContainerId => Some((20, 100)),
        _ => None,
    }
}

pub(crate) struct Owner<'a> {
    pub(crate) principal_id: &'a str,
    pub(crate) upstream_id: Uuid,
    pub(crate) owner_epoch: Option<u64>,
    pub(crate) now_unix_secs: u64,
    pub(crate) ttl_secs: u64,
}

/// Removes resources the principal does not own. `None` means ownership could
/// not be decided, and the page must not be relayed.
///
/// `Some(Some(id))` means nothing is left although the account has more, and
/// the client has no ID of its own to continue from: read on after `id`.
pub(crate) async fn retain_owned(
    store: &dyn UpstreamAffinityStore,
    owner: &Owner<'_>,
    kind: UpstreamAffinityKind,
    page: &mut Value,
) -> Option<Option<String>> {
    let has_more = page.get("has_more").and_then(Value::as_bool) == Some(true);
    let entries = page.get_mut("data")?.as_array_mut()?;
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
                .filter(|binding| {
                    binding.upstream_id == owner.upstream_id
                        && Some(binding.owner_epoch) == owner.owner_epoch
                })
                .map(|binding| binding.key.value_sha256),
        );
    }
    let is_owned = |entry: &Value| digest(entry).is_some_and(|digest| owned.contains(&digest));
    if has_more && id_page_limits(kind).is_some() && !entries.iter().any(is_owned) {
        let last = entries.last().and_then(|entry| entry.get("id"));
        let resume = last.and_then(Value::as_str).map(ToOwned::to_owned);
        entries.clear();
        return Some(resume);
    }
    entries.retain(is_owned);
    Some(None)
}

/// The client's list query, continued after `after` with the largest page.
pub(crate) fn skip_query(kind: UpstreamAffinityKind, query: Option<&str>, after: &str) -> String {
    let mut next = url::form_urlencoded::Serializer::new(String::new());
    next.extend_pairs(
        url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
            .filter(|(name, _)| name != "after" && name != "limit"),
    );
    if let Some((_, max)) = id_page_limits(kind) {
        next.append_pair("limit", &max.to_string());
    }
    next.append_pair("after", after);
    next.finish()
}

/// Cuts a page read with `skip_query` back to the size the client asked for.
pub(crate) fn restore_limit(kind: UpstreamAffinityKind, query: Option<&str>, page: &mut Value) {
    let Some((default, _)) = id_page_limits(kind) else {
        return;
    };
    let limit = url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .find(|(name, _)| name == "limit")
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(default)
        .max(1);
    if let Some(entries) = page.get_mut("data").and_then(Value::as_array_mut)
        && entries.len() > limit
    {
        entries.truncate(limit);
        page["has_more"] = Value::Bool(true);
    }
}

/// Serializes a filtered page.
///
/// `has_more` and the opaque `cursor` are kept so pagination continues.
/// `first_id` and `last_id` name real resources, so they are taken from the
/// entries that remain.
pub(crate) fn into_bytes(mut page: Value) -> Option<Bytes> {
    let object = page.as_object_mut()?;
    let entries = object.get("data")?.as_array()?;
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
