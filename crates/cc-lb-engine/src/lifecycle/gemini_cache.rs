//! Gemini has no implicit-cache creation receipt. A completed input can guide
//! placement, but only a reported read may contribute to a cache cost estimate.
use super::*;
use cc_lb_request_log::{RequestCacheEvidence, RequestNativeCacheObservation};

pub(super) const BOUNDARY: &str = "input-v2";
// Local routing horizons, not provider retention. A weak hint covers an
// immediate follow-up. Keep the existing five-minute horizon for actual reads.
const PLACEMENT_SECS: u64 = 60;
const READ_SECS: u64 = 300;

fn scope(principal: &str, record: &UpstreamRecord) -> String {
    let mut digest = Sha256::new();
    digest.update(b"gemini-placement-v2\0");
    digest.update((principal.len() as u64).to_be_bytes());
    digest.update(principal.as_bytes());
    digest.update(record.owner_epoch.to_be_bytes());
    if record.base_url.is_none()
        && let Some((project, location)) = routing::vertex_scope(record)
    {
        digest.update(b"vertex\0");
        digest.update(project.as_bytes());
        digest.update([0]);
        digest.update(location.as_bytes());
    } else {
        digest.update(b"upstream\0");
        digest.update(record.id.as_bytes());
    }
    provider_cache::encode_identity(digest)
}

pub(super) fn for_dispatch(
    mut native: RequestNativeCacheObservation,
    principal: &str,
    record: &UpstreamRecord,
) -> RequestNativeCacheObservation {
    if native.provider == "gemini" && native.mode == "implicit" && native.identity_hash.is_some() {
        native.scope = Some(scope(principal, record));
    }
    native
}

pub(super) fn expiry(
    native: &RequestNativeCacheObservation,
    model: &str,
    usage: PromptCacheUsage,
    now: u64,
) -> Option<u64> {
    let total = usage.completed_gemini_tokens?;
    native.scope.as_ref()?;
    native.identity_hash.as_ref()?;
    if total == 0
        || usage.cache_read_input_tokens > total
        || usage.cache_write_evidence == RequestCacheEvidence::Invalid
    {
        return None;
    }
    let horizon = match usage.cache_read_evidence {
        RequestCacheEvidence::Positive if usage.cache_read_input_tokens > 0 => READ_SECS,
        RequestCacheEvidence::Unreported
            if total >= provider_cache::gemini_minimum_tokens(model) =>
        {
            PLACEMENT_SECS
        }
        // Supersede older evidence without preferring a known miss.
        RequestCacheEvidence::Zero => 0,
        _ => return None,
    };
    Some(now.saturating_add(horizon))
}

#[derive(Default)]
pub(super) struct Matches {
    pub(super) scores: HashMap<Uuid, CacheScore>,
    // Depth, then recency. Never expose placement as a scored cache hit.
    pub(super) placements: HashMap<Uuid, (usize, u64)>,
}

pub(super) async fn lookup(
    view: &DynamicView,
    principal: &str,
    model: &str,
    keys: &[String],
    now: u64,
) -> Matches {
    if keys.is_empty() || model.is_empty() {
        return Matches::default();
    }
    let Some(allowed) = view.principal_view.allowed_upstreams(principal) else {
        return Matches::default();
    };
    let Some(store) = view.prompt_cache_observation_store_opt() else {
        return Matches::default();
    };
    let candidates: Vec<_> = view
        .upstreams_snapshot()
        .iter()
        .filter(|u| {
            u.enabled
                && u.deleted_at_unix_secs.is_none()
                && RequestKind::GeminiGenerateContent.eligible(u)
        })
        .filter(|u| allowed.is_empty() || allowed.contains(&u.id))
        .filter(|u| cache::upstream_credentials_routable(view, u))
        .map(|u| (u.id, scope(principal, u)))
        .collect();
    match store
        .list_active_gemini_prefixes(&candidates, model, keys, now)
        .await
    {
        Ok(rows) => rank(&candidates, model, keys, rows, now),
        Err(error) => {
            cc_lb_observability::inc_cache_observation_read_failed();
            tracing::warn!(%error,"Gemini cache lookup failed, continuing without prefix preference");
            Matches::default()
        }
    }
}

fn rank(
    candidates: &[(Uuid, String)],
    model: &str,
    keys: &[String],
    rows: Vec<ProviderPromptCacheObservationRecord>,
    now: u64,
) -> Matches {
    let mut result = Matches::default();
    if rows.is_empty() {
        return result;
    }
    let by_id: HashMap<_, _> = candidates.iter().map(|(id, s)| (*id, s.as_str())).collect();
    let mut by_scope = HashMap::new();
    for row in &rows {
        if row.provider != "gemini"
            || row.mode != "implicit"
            || row.canonical_model_id != model
            || row.boundary != BOUNDARY
            || row.retention_secs.is_some()
            || row.evidence_source != "provider_usage_metadata"
            || by_id.get(&row.upstream_id).copied() != Some(row.isolation_scope.as_str())
            || !row.expires_at_unix_secs.is_some_and(|end| end > now)
        {
            continue;
        }
        let Some(depth) = keys.iter().position(|key| *key == row.identity_hash) else {
            continue;
        };
        match row.observed_cached_tokens {
            Some(0) => continue,
            None => {
                let rank = (depth, row.last_observed_at_unix_secs);
                result
                    .placements
                    .entry(row.upstream_id)
                    .and_modify(|old| *old = (*old).max(rank))
                    .or_insert(rank);
            }
            Some(tokens) => {
                // The entire previously submitted input must match. Its read count
                // cannot exceed that input; never add overlapping parent reads.
                let rank = (tokens, depth, row.last_observed_at_unix_secs);
                let best = by_scope
                    .entry(row.isolation_scope.as_str())
                    .or_insert((rank, row));
                if rank > best.0 {
                    *best = (rank, row);
                }
            }
        }
    }
    for (id, scope) in candidates {
        if let Some((_, row)) = by_scope.get(scope.as_str()) {
            result
                .scores
                .insert(*id, cache::native_cache_score_from_record(row));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completed_inputs_are_separate_from_cache_reads() {
        let mut record = UpstreamRecord {
            id: Uuid::from_u128(1),
            ..Default::default()
        };
        let native = for_dispatch(
            RequestNativeCacheObservation {
                provider: "gemini".into(),
                mode: "implicit".into(),
                identity_hash: Some("key".into()),
                ..Default::default()
            },
            "alice",
            &record,
        );
        let original = native.scope.as_deref().unwrap();
        assert_ne!(original, scope("bob", &record));
        record.owner_epoch += 1;
        assert_ne!(original, scope("alice", &record));
        let model = "gemini-helium";
        let mut usage = PromptCacheUsage::default();
        assert_eq!(expiry(&native, model, usage, 100), None);
        usage.completed_gemini_tokens = Some(4095);
        assert_eq!(expiry(&native, model, usage, 100), None);
        usage.completed_gemini_tokens = Some(4096);
        assert_eq!(expiry(&native, model, usage, 100), Some(160));
        usage.cache_read_evidence = RequestCacheEvidence::Zero;
        assert_eq!(expiry(&native, model, usage, 100), Some(100));
        usage.cache_read_evidence = RequestCacheEvidence::Invalid;
        assert_eq!(expiry(&native, model, usage, 100), None);
        usage.cache_read_evidence = RequestCacheEvidence::Positive;
        usage.cache_read_input_tokens = 4000;
        assert_eq!(expiry(&native, model, usage, 100), Some(400));
        usage.cache_read_input_tokens = 5000;
        assert_eq!(expiry(&native, model, usage, 100), None);
    }

    #[test]
    fn only_positive_reads_score_and_never_sum_overlapping_prefixes() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let c = Uuid::from_u128(3);
        let candidates = [(a, "west".into()), (b, "west".into()), (c, "east".into())];
        let model = "gemini-helium";
        let keys = ["first".into(), "deep".into()];
        let observed = |id, scope: &str, key: &str, tokens| ProviderPromptCacheObservationRecord {
            upstream_id: id,
            provider: "gemini".into(),
            mode: "implicit".into(),
            canonical_model_id: model.into(),
            isolation_scope: scope.into(),
            identity_hash: key.into(),
            boundary: BOUNDARY.into(),
            evidence_source: "provider_usage_metadata".into(),
            observed_cached_tokens: tokens,
            observed_write_tokens: None,
            retention_secs: None,
            expires_at_unix_secs: Some(200),
            last_observed_at_unix_secs: 100,
        };
        let rows = vec![
            observed(a, "west", "first", Some(6000)),
            observed(a, "west", "deep", Some(7000)),
            observed(b, "west", "other", Some(9999)),
            observed(c, "west", "deep", Some(10000)),
            observed(c, "east", "first", None),
            observed(c, "east", "deep", None),
        ];
        let result = rank(&candidates, model, &keys, rows.clone(), 120);
        for id in [a, b] {
            assert_eq!(result.scores[&id].predicted_cache_read_tokens, 7000);
        }
        assert!(!result.scores.contains_key(&c));
        assert_eq!(result.placements[&c], (1, 100));
        let expired = rank(&candidates, model, &keys, rows, 200);
        assert!(expired.placements.is_empty() && expired.scores.is_empty());
    }
}
