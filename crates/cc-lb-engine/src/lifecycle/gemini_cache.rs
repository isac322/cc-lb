//! Implicit Gemini locality is advisory. Explicit cachedContent ownership is
//! resolved by the affinity store before this code runs.
use super::*;
use crate::provider_cache::GeminiPrefix;
use cc_lb_control::gemini_cache::expires_at_ms;
use cc_lb_request_log::{RequestCacheEvidence, RequestNativeCacheObservation};
use cc_lb_storage_api::GeminiCacheHint;

fn scope(principal: &str, model: &str, record: &UpstreamRecord) -> String {
    let mut digest = Sha256::new();
    digest.update(b"gemini-placement-v3\0");
    for field in [principal, model] {
        digest.update((field.len() as u64).to_be_bytes());
        digest.update(field.as_bytes());
    }
    digest.update(record.owner_epoch.to_be_bytes());
    if record.base_url.is_none()
        && let Some(cc_lb_domain::VertexTarget::Regional {
            project_id,
            location,
        }) = record.vertex.as_ref().map(|v| &v.target)
    {
        digest.update(b"vertex\0");
        digest.update(project_id.as_bytes());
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
    model: &str,
    record: &UpstreamRecord,
) -> RequestNativeCacheObservation {
    if native.provider == "gemini" && native.mode == "implicit" && native.identity_hash.is_some() {
        native.scope = Some(scope(principal, model, record));
    }
    native
}

pub(super) fn is_implicit(context: &PromptCacheObservationContext) -> bool {
    context
        .native_cache
        .as_ref()
        .is_some_and(|native| native.provider == "gemini" && native.mode == "implicit")
}

pub(super) fn observe(
    context: &PromptCacheObservationContext,
    usage: PromptCacheUsage,
    template: Option<&str>,
    prediction: Option<Prediction>,
    now_ms: u64,
) {
    let Some(native) = &context.native_cache else {
        return;
    };
    let (Some(index), Some(scope), Some(prefix), Some(prompt_tokens)) = (
        context.sink.gemini_index(),
        native.scope.as_ref(),
        native.identity_hash.as_ref(),
        usage.completed_gemini_tokens,
    ) else {
        return;
    };
    if prompt_tokens == 0
        || usage.cache_read_input_tokens > prompt_tokens
        || usage.cache_write_evidence == RequestCacheEvidence::Invalid
    {
        return;
    }
    let read_tokens = match usage.cache_read_evidence {
        RequestCacheEvidence::Positive if usage.cache_read_input_tokens > 0 => {
            Some(usage.cache_read_input_tokens)
        }
        RequestCacheEvidence::Unreported
            if prompt_tokens
                >= provider_cache::gemini_minimum_tokens(&context.canonical_model_id) =>
        {
            None
        }
        RequestCacheEvidence::Zero => Some(0),
        _ => return,
    };
    if let Some(prediction) = prediction {
        // Native Gemini usually omits the counter on full-price replies.
        // This is evidence about a *reported discount*, not an assertion that
        // no cache exists. Keep the original evidence in the hint and billing.
        let discount = read_tokens.or_else(|| {
            (usage.gemini_usage_reconciled
                && prediction.previous.is_some_and(|read| read > 0)
                && prediction.age_ms >= 60_000)
                .then_some(0)
        });
        index.record_outcome(
            scope,
            prediction.previous,
            prediction.capacity,
            discount,
            prediction.age_ms,
        );
    }
    // A shared system prompt has no separately reported token count. Give it
    // only a placement hint even when a longer input recorded a positive hit.
    for (key, read) in std::iter::once((prefix.as_str(), read_tokens))
        .chain(template.map(|t| (t, read_tokens.filter(|&n| n == 0))))
    {
        let hint = GeminiCacheHint {
            upstream_id: context.upstream_id,
            scope: scope.clone(),
            prefix: key.to_owned(),
            prompt_tokens,
            read_tokens: read,
            observed_at_ms: now_ms,
        };
        index.insert(hint.clone(), now_ms);
        // Remote fanout is allowed to drop on saturation. Never await it.
        let _ = context.sink.enqueue_gemini(hint);
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Prediction {
    previous: Option<u64>,
    capacity: u64,
    age_ms: u64,
}

#[derive(Default)]
pub(super) struct Matches {
    pub(super) scores: HashMap<Uuid, CacheScore>,
    predictions: Vec<(Uuid, Prediction)>,
    pub(super) templates: HashMap<Uuid, u64>,
}

impl Matches {
    pub(super) fn prediction(&self, id: Uuid) -> Option<Prediction> {
        self.predictions
            .iter()
            .find(|entry| entry.0 == id)
            .map(|entry| entry.1)
    }
}

// Google documents the suffix for Gemini 4. Vertex 3.8 Flash also showed
// this window in repeat and append probes. Do not generalize to Flash Lite.
fn predicted_read(model: &str, hint: &GeminiCacheHint, added_bytes: u64) -> u64 {
    let read = hint.read_tokens.filter(|&t| t > 0);
    if read.is_none() && hint.prompt_tokens < provider_cache::gemini_minimum_tokens(model) {
        return 0;
    };
    let family = model.rsplit('/').next().unwrap_or(model);
    if matches!(family, "gemini-helium" | "gemini-4" | "gemini-3.8-flash")
        || family.starts_with("gemini-4-")
    {
        const WINDOW: u64 = 2050;
        if added_bytes / 4 >= WINDOW {
            hint.prompt_tokens
        } else {
            hint.prompt_tokens.saturating_sub(WINDOW)
        }
    } else {
        // For models without a documented suffix, the same input has the
        // same ceiling regardless of how much a previous turn reused.
        hint.prompt_tokens
    }
}

// A confidence-weighted read still wins against zero even if it is one
// token. Gradually release that preference after the immediate turn. Keep
// the same draw for all peers so matching extra prefixes cannot amplify it.
fn prefer_by_age(age_ms: u64, retention: f64, draw: impl FnOnce() -> f64) -> bool {
    age_ms < 60_000 || draw() < retention
}

pub(super) fn lookup<'v>(
    view: &'v DynamicView,
    locations: &mut vertex_location::VertexLocations<'v>,
    principal: &str,
    model: &str,
    keys: &[GeminiPrefix],
    now_ms: u64,
    request_id: &str,
) -> Matches {
    let mut result = Matches::default();
    let Some(last) = keys.last() else {
        return result;
    };
    let Some(index) = view.prompt_cache_observation_sink.gemini_index() else {
        return result;
    };
    let Some(allowed) = view.principal_view.allowed_upstreams(principal) else {
        return result;
    };
    if model.is_empty() || allowed.len() == 1 {
        return result;
    }
    let upstreams = view.upstreams_snapshot();
    if upstreams.len() < 2 {
        return result;
    }
    let mut draw = None;
    for u in upstreams
        .iter()
        .filter(|u| {
            u.enabled
                && u.deleted_at_unix_secs.is_none()
                && RequestKind::GeminiGenerateContent.eligible(u)
        })
        .filter(|u| allowed.is_empty() || allowed.contains(&u.id))
        .filter(|u| cache::upstream_credentials_routable(view, u))
    {
        // Implicit caches live at one location: score the one that will serve.
        let Some(effective) = locations.effective(u, now_ms / 1000) else {
            continue;
        };
        let scope = scope(principal, model, effective);
        // For the same model and rate, maximizing expected reads maximizes
        // savings. The price-aware filter consumes this same weighted count.
        let mut best = None;
        let mut feedback = None;
        let mut max_read = 0;
        for key in keys.iter().rev() {
            let Some(hint) = index.completed_input(&scope, &key.hash, now_ms) else {
                continue;
            };
            if key.template {
                if best.is_none() && hint.upstream_id == u.id && hint.read_tokens != Some(0) {
                    result.templates.insert(u.id, hint.observed_at_ms);
                }
                continue;
            }
            let capacity =
                predicted_read(model, &hint, last.text_bytes.saturating_sub(key.text_bytes));
            if capacity <= max_read {
                continue;
            }
            let (fraction, retention) = index.estimate(&hint, now_ms);
            let expected = (capacity as f64 * fraction).round() as u64;
            let prediction = Prediction {
                previous: hint.read_tokens,
                capacity,
                age_ms: now_ms.saturating_sub(hint.observed_at_ms),
            };
            // Even when we release preference and ordinary routing happens to
            // choose this destination, keep a feedback target. Never let an
            // old rejected match mask a fresher, shorter eligible ancestor.
            if feedback.is_none_or(|(amount, _)| expected > amount) {
                feedback = Some((expected, prediction));
            }
            if expected > max_read
                && prefer_by_age(prediction.age_ms, retention, || {
                    *draw.get_or_insert_with(|| index.preference_draw(request_id))
                })
            {
                max_read = expected;
                best = Some((prediction, fraction, expires_at_ms(&hint)));
            }
        }
        if let Some((prediction, fraction, expiry)) = best {
            result.predictions.push((u.id, prediction));
            let mut score = cache::native_read_score(max_read, Some(expiry / 1000));
            score.confidence = fraction as f32;
            score.ambiguity_reason = Some("gemini_implicit_prefix_estimate".to_owned());
            result.scores.insert(u.id, score);
        } else if let Some((_, prediction)) = feedback {
            result.predictions.push((u.id, prediction));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aging_adjusts_selection_and_releases_stale_singletons() {
        let index = cc_lb_control::gemini_cache::GeminiIndex::default();
        let hint = GeminiCacheHint {
            upstream_id: Uuid::from_u128(1),
            scope: format!("sha256:{:064x}", 1),
            prefix: format!("sha256:{:064x}", 2),
            prompt_tokens: 10_000,
            read_tokens: Some(7900),
            observed_at_ms: 10,
        };
        let successes = |age| {
            let (_, strength) = index.estimate(&hint, 10 + age);
            (0..1000)
                .filter(|n| prefer_by_age(age, strength, || f64::from(*n) / 1000.))
                .count()
        };
        assert_eq!(successes(1000), 1000);
        let after = successes(301_000);
        assert!((1..1000).contains(&after));
        assert!(successes(3_600_000) < after);
        assert_eq!(successes(86_400_000), 0);
        for _ in 0..16 {
            index.record_outcome(&hint.scope, hint.read_tokens, 7950, Some(7950), 301_000);
        }
        assert!(successes(301_000) > after);
        for _ in 0..32 {
            index.record_outcome(&hint.scope, hint.read_tokens, 7950, Some(0), 301_000);
        }
        assert!(successes(301_000) < after);
    }

    #[test]
    fn gemini_scope_includes_principal_model_owner_and_destination() {
        let mut record = UpstreamRecord {
            id: Uuid::from_u128(1),
            ..Default::default()
        };
        let original = scope("alice", "gemini-helium", &record);
        assert_ne!(original, scope("bob", "gemini-helium", &record));
        assert_ne!(original, scope("alice", "gemini-4-hydrogen", &record));
        record.owner_epoch += 1;
        assert_ne!(original, scope("alice", "gemini-helium", &record));
        record.owner_epoch -= 1;
        record.id = Uuid::from_u128(2);
        assert_ne!(original, scope("alice", "gemini-helium", &record));
    }

    #[test]
    fn gemini_project_miss_cancels_a_peer_credentials_read_without_crossing_locations() {
        let regional = |id, project: &str, region: &str| UpstreamRecord {
            id: Uuid::from_u128(id),
            kind: StorageUpstreamKind::VertexCredential,
            vertex: Some(cc_lb_domain::VertexUpstreamConfig {
                target: cc_lb_domain::VertexTarget::Regional {
                    project_id: project.into(),
                    location: region.into(),
                },
                api_version: Default::default(),
                fallback_locations: Vec::new(),
            }),
            ..Default::default()
        };
        let a = regional(1, "p1", "us-central1");
        let b = regional(2, "p1", "us-central1");
        let key = |u: &UpstreamRecord| scope("alice", "gemini-helium", u);
        assert_eq!(key(&a), key(&b));
        assert_ne!(key(&a), key(&regional(3, "p1", "europe-west4")));
        assert_ne!(key(&a), key(&regional(4, "p2", "us-central1")));
        let index = cc_lb_control::gemini_cache::GeminiIndex::default();
        let prefix = format!("sha256:{:064x}", 17);
        let mut hint = GeminiCacheHint {
            upstream_id: a.id,
            scope: key(&a),
            prefix: prefix.clone(),
            prompt_tokens: 10_000,
            read_tokens: Some(7950),
            observed_at_ms: 100,
        };
        index.insert(hint.clone(), 100);
        assert!(index.get(&key(&b), &prefix, 101).is_some());
        hint.upstream_id = b.id;
        hint.observed_at_ms = 101;
        hint.read_tokens = Some(0);
        index.insert(hint, 101);
        assert!(index.get(&key(&a), &prefix, 102).is_none());
    }

    #[test]
    fn gemini_window_limits_capacity_for_both_hits_and_possible_new_entries() {
        let mut h = GeminiCacheHint {
            upstream_id: Uuid::from_u128(1),
            scope: String::new(),
            prefix: String::new(),
            prompt_tokens: 10000,
            read_tokens: Some(8100),
            observed_at_ms: 10,
        };
        for model in [
            "gemini-helium",
            "gemini-4-hydrogen",
            "gemini-4-argon",
            "models/gemini-3.8-flash",
        ] {
            assert_eq!(predicted_read(model, &h, 8199), 7950);
            assert_eq!(predicted_read(model, &h, 8200), 10000);
        }
        assert_eq!(predicted_read("gemini-2.5-pro", &h, 0), 10_000);
        assert_eq!(predicted_read("gemini-3.5-flash-lite", &h, 0), 10_000);
        assert_eq!(predicted_read("gemini-3.8-flash-tts", &h, 0), 10_000);
        for prior in [None, Some(0)] {
            h.read_tokens = prior;
            h.prompt_tokens = 10_000;
            assert_eq!(predicted_read("gemini-helium", &h, 12000), 10_000);
            assert_eq!(predicted_read("gemini-3.8-flash", &h, 400), 7950);
            assert_eq!(predicted_read("gemini-3.5-flash-lite", &h, 400), 10_000);
            h.prompt_tokens = 4095;
            assert_eq!(predicted_read("gemini-helium", &h, 12000), 0);
        }
    }
}
