//! Per-upstream OpenAI Codex `/models` capability cache, cold-start plan seed,
//! and principal-scoped catalog union.
//!
//! OpenAI OAuth (`openai_oauth`) accounts on different plans (for example Pro
//! 200 vs Pro 100 / Team / Plus) expose different model lists and per-model
//! `service_tiers` (such as `"ultrafast"`). The background OAuth scheduler
//! refreshes `/backend-api/codex/models` off the request path and persists
//! fenced snapshots in `meta_kv`, while [`CodexModelCatalogCache`] serves
//! zero-I/O routing classification and catalog union reads on the hot path.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub use cc_lb_storage_api::{CODEX_MODEL_CATALOG_META_PREFIX, codex_model_catalog_meta_key};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// Default interval between background `/codex/models` refreshes per upstream.
pub const DEFAULT_CODEX_MODEL_CATALOG_REFRESH_INTERVAL_SECS: u64 = 15 * 60;

/// Maximum age after which a cached snapshot is treated as stale for routing
/// classification (falls back to cold-start plan seed until refreshed).
pub const CODEX_MODEL_CATALOG_MAX_STALENESS_SECS: u64 = 24 * 60 * 60;

/// Parses an upstream UUID from a `codex_model_catalog_v1:<uuid>` meta key.
pub fn upstream_id_from_codex_model_catalog_meta_key(key: &str) -> Option<Uuid> {
    key.strip_prefix(CODEX_MODEL_CATALOG_META_PREFIX)
        .and_then(|raw| Uuid::parse_str(raw).ok())
}

/// Soft-prefer capability tier for one OpenAI OAuth candidate on a request.
///
/// Ordered from most preferred to least preferred.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CodexCapabilityTier {
    /// Confirmed (by warm catalog or cold-start plan seed) to support the
    /// requested model and requested `service_tier`.
    ModelAndTierSupported = 0,
    /// Confirmed to support the requested model, or cold-start plan seed
    /// indicates the requested `service_tier` is unsupported.
    ModelSupported = 1,
    /// Neither a fresh catalog snapshot nor a decisive plan seed is available.
    Unknown = 2,
    /// Warm catalog snapshot is present and does not advertise the requested
    /// model.
    ModelUnsupported = 3,
}

/// One model entry extracted from an upstream's `/codex/models` response.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodexCatalogModelEntry {
    pub slug: String,
    /// Normalized lowercase service tier identifiers advertised for this model,
    /// if the upstream included `service_tiers`.
    #[serde(default)]
    pub service_tiers: Option<Vec<String>>,
    /// Raw JSON object from the upstream catalog, preserved for lossless
    /// `/codex/models` union responses.
    pub raw: Value,
}

/// Fenced per-upstream snapshot of `/backend-api/codex/models`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CodexModelCatalogSnapshot {
    pub upstream_id: Uuid,
    /// OAuth account/workspace ID fence so account replacement invalidates
    /// stale capability data.
    #[serde(default)]
    pub account_id: Option<String>,
    /// Normalized upstream base URL fence so destination changes invalidate
    /// stale capability data.
    pub base_url: String,
    pub observed_at_unix_secs: u64,
    /// Old writers only record seconds. Retain their encoding and accept
    /// their rows, while ordering current writers within the same second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_unix_millis: Option<u64>,
    pub models: Vec<CodexCatalogModelEntry>,
}

/// Drift observation emitted when a live `/codex/models` snapshot disagrees
/// with the cold-start `plan_type` seed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanSeedDrift {
    pub plan: String,
    pub service_tier: &'static str,
    pub seed_expected: bool,
    pub observed: bool,
}

/// Parses a raw `/codex/models` JSON payload into a fenced
/// [`CodexModelCatalogSnapshot`].
///
/// Returns `None` when the body does not contain a non-empty `models` array
/// with at least one valid model slug, so malformed or partial responses never
/// overwrite a last-good snapshot.
pub fn parse_codex_models_snapshot(
    upstream_id: Uuid,
    account_id: Option<String>,
    base_url: String,
    observed_at_unix_secs: u64,
    body: &Value,
) -> Option<CodexModelCatalogSnapshot> {
    let raw_models = body.get("models")?.as_array()?;
    let mut models = Vec::with_capacity(raw_models.len());
    let mut seen = HashSet::new();

    for entry in raw_models {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(slug) = obj
            .get("slug")
            .or_else(|| obj.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen.insert(slug.to_ascii_lowercase()) {
            continue;
        }
        let service_tiers = extract_service_tiers(obj.get("service_tiers"));
        models.push(CodexCatalogModelEntry {
            slug: slug.to_owned(),
            service_tiers,
            raw: entry.clone(),
        });
    }

    if models.is_empty() {
        return None;
    }

    Some(CodexModelCatalogSnapshot {
        upstream_id,
        account_id: normalize_opt_str(account_id.as_deref()),
        base_url: normalize_base_url(&base_url),
        observed_at_unix_secs,
        observed_at_unix_millis: None,
        models,
    })
}

/// Cold-start `plan_type` seed predicting `service_tier` eligibility before an
/// upstream's first `/codex/models` snapshot is collected.
///
/// This seed predicts `service_tier` eligibility ONLY, never model
/// availability. Returns `None` when the plan or tier is unknown/neutral.
pub fn cold_start_plan_supports_service_tier(
    plan: Option<&str>,
    service_tier: &str,
) -> Option<bool> {
    let tier = service_tier.trim().to_ascii_lowercase();
    let plan = plan?.trim().to_ascii_lowercase();
    if plan.is_empty() {
        return None;
    }
    match tier.as_str() {
        "ultrafast" => match plan.as_str() {
            "pro" => Some(true),
            "prolite" | "team" | "plus" | "free" | "go" | "business" => Some(false),
            // Enterprise / Edu workspaces can enable ultrafast selectively;
            // treat as Unknown until observed via /codex/models.
            _ => None,
        },
        "priority" => match plan.as_str() {
            "pro" | "prolite" | "team" | "plus" | "business" | "enterprise" | "edu" => Some(true),
            _ => None,
        },
        _ => None,
    }
}

/// Cold-start preference rank for selecting an upstream to forward
/// `GET /models` when no cached `/codex/models` snapshots exist yet.
///
/// Higher rank means broader expected catalog & tier coverage.
pub fn cold_start_plan_catalog_priority(plan: Option<&str>) -> u8 {
    let Some(plan) = plan.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    match plan.to_ascii_lowercase().as_str() {
        "pro" => 3,
        "enterprise" | "business" | "edu" => 2,
        "prolite" | "team" | "plus" => 1,
        _ => 0,
    }
}

/// Compares a live `/codex/models` snapshot against the cold-start `plan_type`
/// seed and returns any contradictions for drift telemetry.
pub fn detect_plan_seed_drift(
    plan: Option<&str>,
    snapshot: &CodexModelCatalogSnapshot,
) -> Vec<PlanSeedDrift> {
    let Some(plan_clean) = plan.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let mut drifts = Vec::new();
    if let Some(seed_expected) =
        cold_start_plan_supports_service_tier(Some(plan_clean), "ultrafast")
    {
        let any_tier_metadata = snapshot
            .models
            .iter()
            .any(|entry| entry.service_tiers.is_some());
        if any_tier_metadata {
            let observed = snapshot.models.iter().any(|entry| {
                entry
                    .service_tiers
                    .as_ref()
                    .is_some_and(|tiers| tiers.iter().any(|t| t.eq_ignore_ascii_case("ultrafast")))
            });
            if observed != seed_expected {
                drifts.push(PlanSeedDrift {
                    plan: plan_clean.to_ascii_lowercase(),
                    service_tier: "ultrafast",
                    seed_expected,
                    observed,
                });
            }
        }
    }
    drifts
}

/// In-memory cache of per-upstream Codex model catalog snapshots and OAuth plan
/// hints, shared via `Arc<RwLock<_>>` across `DynamicView` generations and the
/// background scheduler.
#[derive(Clone, Debug, Default)]
pub struct CodexModelCatalogCache {
    snapshots: HashMap<Uuid, Arc<CodexModelCatalogSnapshot>>,
    plans: HashMap<Uuid, String>,
    live_fences: HashMap<Uuid, (Option<String>, String)>,
    revisions: HashMap<Uuid, String>,
    last_attempts: HashMap<Uuid, CatalogRefreshAttempt>,
}

#[derive(Clone, Debug)]
struct CatalogRefreshAttempt {
    account_id: Option<String>,
    base_url: String,
    unix_secs: u64,
}

impl CodexModelCatalogCache {
    /// Inserts or updates a snapshot, enforcing monotonic timestamps within the
    /// same `(account_id, base_url)` fence and replacing immediately when the
    /// account or destination changes.
    pub fn upsert_snapshot(&mut self, mut snapshot: CodexModelCatalogSnapshot) -> bool {
        snapshot.account_id = normalize_opt_str(snapshot.account_id.as_deref());
        snapshot.base_url = normalize_base_url(&snapshot.base_url);
        if let Some(existing) = self.snapshots.get(&snapshot.upstream_id)
            && existing.account_id == snapshot.account_id
            && existing.base_url == snapshot.base_url
            && (snapshot.observed_at_unix_secs < existing.observed_at_unix_secs
                || (snapshot.observed_at_unix_secs == existing.observed_at_unix_secs
                    && snapshot
                        .observed_at_unix_millis
                        .zip(existing.observed_at_unix_millis)
                        .is_some_and(|(incoming, cached)| incoming < cached)))
        {
            return false;
        }
        self.snapshots
            .insert(snapshot.upstream_id, Arc::new(snapshot));
        true
    }

    /// Updates the cached `plan_type` hint for an upstream.
    pub fn set_plan(&mut self, upstream_id: Uuid, plan: Option<String>) {
        match normalize_opt_str(plan.as_deref()) {
            Some(plan) => {
                self.plans.insert(upstream_id, plan);
            }
            None => {
                self.plans.remove(&upstream_id);
            }
        }
    }

    pub fn set_plan_for_fence(
        &mut self,
        upstream_id: Uuid,
        account: Option<&str>,
        base_url: &str,
        plan: String,
    ) {
        if self
            .live_fences
            .get(&upstream_id)
            .is_some_and(|(live_account, live_base)| {
                matches_fence(account, base_url, live_account.as_deref(), live_base)
            })
        {
            self.set_plan(upstream_id, Some(plan));
        }
    }

    /// Returns the cached `plan_type` hint for an upstream, if known.
    pub fn plan_for(&self, upstream_id: Uuid) -> Option<&str> {
        self.plans.get(&upstream_id).map(String::as_str)
    }

    /// Returns the cached snapshot for an upstream, if present.
    pub fn snapshot_for(&self, upstream_id: Uuid) -> Option<&CodexModelCatalogSnapshot> {
        self.snapshots.get(&upstream_id).map(Arc::as_ref)
    }

    /// Removes all cached catalog state for a deleted or disabled upstream.
    pub fn remove_upstream(&mut self, upstream_id: Uuid) {
        self.snapshots.remove(&upstream_id);
        self.plans.remove(&upstream_id);
        self.live_fences.remove(&upstream_id);
        self.revisions.remove(&upstream_id);
        self.last_attempts.remove(&upstream_id);
    }

    /// Records a background refresh attempt timestamp so repeated failures or
    /// non-catalog responses back off for `refresh_interval_secs`.
    pub fn record_refresh_attempt(
        &mut self,
        upstream_id: Uuid,
        account_id: Option<&str>,
        base_url: &str,
        now_unix_secs: u64,
    ) {
        if let Some(attempt) = self.last_attempts.get_mut(&upstream_id)
            && matches_fence(
                attempt.account_id.as_deref(),
                &attempt.base_url,
                account_id,
                base_url,
            )
        {
            attempt.unix_secs = attempt.unix_secs.max(now_unix_secs);
            return;
        }
        self.last_attempts.insert(
            upstream_id,
            CatalogRefreshAttempt {
                account_id: normalize_opt_str(account_id),
                base_url: normalize_base_url(base_url),
                unix_secs: now_unix_secs,
            },
        );
    }

    /// Returns `true` when `upstream_id` currently has a fresh snapshot.
    pub fn has_fresh_snapshot(&self, upstream_id: Uuid, now_unix_secs: u64) -> bool {
        self.fresh_snapshot(upstream_id, now_unix_secs).is_some()
    }

    /// Installs the live fences for a new view. A slot belonging to an older
    /// account or endpoint must not take its snapshot or revision with it.
    pub fn configure_catalog_slots(
        &mut self,
        plans: HashMap<Uuid, String>,
        live_fences: HashMap<Uuid, (Option<String>, String)>,
    ) {
        self.plans = plans
            .into_iter()
            .filter_map(|(id, plan)| {
                if !live_fences.contains_key(&id) {
                    return None;
                }
                normalize_opt_str(Some(&plan)).map(|clean| (id, clean))
            })
            .collect();
        self.snapshots.retain(|id, snap| {
            live_fences.get(id).is_some_and(|(account, base)| {
                matches_fence(
                    snap.account_id.as_deref(),
                    &snap.base_url,
                    account.as_deref(),
                    base,
                )
            })
        });
        self.revisions.retain(|id, _| {
            live_fences.get(id).is_some_and(|(account, base)| {
                self.live_fences
                    .get(id)
                    .is_some_and(|(old_account, old_base)| {
                        matches_fence(old_account.as_deref(), old_base, account.as_deref(), base)
                    })
            })
        });
        self.last_attempts.retain(|id, attempt| {
            live_fences.get(id).is_some_and(|(account, base)| {
                matches_fence(
                    attempt.account_id.as_deref(),
                    &attempt.base_url,
                    account.as_deref(),
                    base,
                )
            })
        });
        self.live_fences = live_fences;
    }

    pub fn catalog_revisions(&self, ids: Option<&HashSet<Uuid>>) -> Vec<(Uuid, Option<String>)> {
        let revision = |id: &Uuid| (*id, self.revisions.get(id).cloned());
        match ids {
            Some(ids) => ids
                .iter()
                .filter(|id| self.live_fences.contains_key(id))
                .map(revision)
                .collect(),
            None => self.live_fences.keys().map(revision).collect(),
        }
    }

    /// Applies the result of a serialized durable read. A deleted row
    /// invalidates its slot; unreadable data keeps any previously valid snapshot.
    pub fn apply_catalog_change(
        &mut self,
        upstream_id: Uuid,
        revision: Option<String>,
        snapshot: Option<CodexModelCatalogSnapshot>,
    ) {
        let Some((account, base)) = self.live_fences.get(&upstream_id) else {
            return;
        };
        let Some(revision) = revision else {
            self.revisions.remove(&upstream_id);
            self.snapshots.remove(&upstream_id);
            self.last_attempts.remove(&upstream_id);
            return;
        };

        if let Some(snapshot) = snapshot
            && snapshot.upstream_id == upstream_id
            && !snapshot.models.is_empty()
            && matches_fence(
                snapshot.account_id.as_deref(),
                &snapshot.base_url,
                account.as_deref(),
                base,
            )
        {
            self.upsert_snapshot(snapshot);
        }
        self.revisions.insert(upstream_id, revision);
    }

    /// Returns `true` when this upstream has no valid snapshot for its current
    /// `(account_id, base_url)` fence or its snapshot is older than
    /// `refresh_interval_secs`.
    pub fn should_refresh(
        &self,
        upstream_id: Uuid,
        account_id: Option<&str>,
        base_url: &str,
        now_unix_secs: u64,
        refresh_interval_secs: u64,
    ) -> bool {
        if let Some(attempt) = self.last_attempts.get(&upstream_id)
            && matches_fence(
                attempt.account_id.as_deref(),
                &attempt.base_url,
                account_id,
                base_url,
            )
            && now_unix_secs.saturating_sub(attempt.unix_secs) < refresh_interval_secs
        {
            return false;
        }
        let Some(existing) = self.snapshots.get(&upstream_id) else {
            return true;
        };
        if !matches_fence(
            existing.account_id.as_deref(),
            &existing.base_url,
            account_id,
            base_url,
        ) {
            return true;
        }
        now_unix_secs.saturating_sub(existing.observed_at_unix_secs) >= refresh_interval_secs
    }

    /// Classifies an OpenAI OAuth candidate into a 4-tier soft-prefer bucket
    /// for `(model, requested_service_tier)`.
    pub fn classify_candidate(
        &self,
        upstream_id: Uuid,
        model: &str,
        requested_service_tier: Option<&str>,
        now_unix_secs: u64,
    ) -> CodexCapabilityTier {
        let req_tier = normalize_requested_tier(requested_service_tier);
        let plan = self.plans.get(&upstream_id).map(String::as_str);

        if let Some(snapshot) = self.fresh_snapshot(upstream_id, now_unix_secs) {
            if let Some(entry) = snapshot.find_model(model) {
                let Some(tier) = req_tier else {
                    return CodexCapabilityTier::ModelAndTierSupported;
                };
                return match &entry.service_tiers {
                    Some(tiers) => {
                        if tiers.iter().any(|t| t.eq_ignore_ascii_case(tier)) {
                            CodexCapabilityTier::ModelAndTierSupported
                        } else {
                            CodexCapabilityTier::ModelSupported
                        }
                    }
                    None => match cold_start_plan_supports_service_tier(plan, tier) {
                        Some(false) => CodexCapabilityTier::ModelSupported,
                        Some(true) | None => CodexCapabilityTier::ModelAndTierSupported,
                    },
                };
            }
            return CodexCapabilityTier::ModelUnsupported;
        }

        // Cold start: no fresh /codex/models snapshot yet. Use plan_type seed
        // for service_tier eligibility only (never mark model unsupported).
        let Some(tier) = req_tier else {
            return CodexCapabilityTier::Unknown;
        };
        match cold_start_plan_supports_service_tier(plan, tier) {
            Some(true) => CodexCapabilityTier::ModelAndTierSupported,
            Some(false) => CodexCapabilityTier::ModelSupported,
            None => CodexCapabilityTier::Unknown,
        }
    }

    /// Returns `true` ONLY when positive evidence (a fresh `/codex/models`
    /// snapshot or a decisive cold-start `plan_type` seed) indicates that
    /// `upstream_id` does not support `requested_service_tier` for `model`.
    ///
    /// Used to prevent `SentFallback` from falsely promoting a provider
    /// `"default"`/`"auto"` response tier to `"ultrafast"` on a fallback turn.
    pub fn is_tier_known_unsupported(
        &self,
        upstream_id: Uuid,
        model: &str,
        requested_service_tier: &str,
        now_unix_secs: u64,
    ) -> bool {
        let Some(tier) = normalize_requested_tier(Some(requested_service_tier)) else {
            return false;
        };
        let plan = self.plans.get(&upstream_id).map(String::as_str);
        if let Some(snapshot) = self.fresh_snapshot(upstream_id, now_unix_secs) {
            if let Some(entry) = snapshot.find_model(model) {
                return match &entry.service_tiers {
                    Some(tiers) => !tiers.iter().any(|t| t.eq_ignore_ascii_case(tier)),
                    None => cold_start_plan_supports_service_tier(plan, tier) == Some(false),
                };
            }
            return false;
        }
        cold_start_plan_supports_service_tier(plan, tier) == Some(false)
    }

    /// Merges the cached `/codex/models` snapshots across `eligible_upstream_ids`
    /// into a single deterministic Codex catalog JSON (`{"models": [...]}`).
    ///
    /// Returns `None` when none of the eligible upstreams have a fresh cached
    /// snapshot (signaling cold-start upstream forwarding).
    pub fn union_codex_catalog(
        &self,
        eligible_upstream_ids: &[Uuid],
        now_unix_secs: u64,
    ) -> Option<Value> {
        if eligible_upstream_ids.is_empty() {
            return None;
        }
        let snaps: Vec<&CodexModelCatalogSnapshot> = eligible_upstream_ids
            .iter()
            .filter_map(|id| self.fresh_snapshot(*id, now_unix_secs))
            .collect();
        // Never serve a partial union as authoritative: if any eligible
        // upstream is still cold or stale, fall back to single-upstream
        // forwarding (which prefers the broadest cold plan and read-only
        // merges any already-warm snapshots). Synchronous multi-upstream
        // fan-out on the proxy hot path is intentionally avoided; the
        // background OAuth scheduler warms all accounts off-path so steady-
        // state calls serve the complete union locally.
        if snaps.len() != eligible_upstream_ids.len() {
            return None;
        }

        self.merge_snapshots(snaps)
    }

    /// Merges a freshly fetched live `/codex/models` snapshot with all other
    /// fresh cached snapshots in `eligible_upstream_ids` so a mixed warm/cold
    /// pool immediately returns a merged union rather than one upstream's view.
    pub fn merge_live_with_cached_catalog(
        &self,
        eligible_upstream_ids: &[Uuid],
        live_snapshot: &CodexModelCatalogSnapshot,
        now_unix_secs: u64,
    ) -> Option<Value> {
        let mut snaps: Vec<&CodexModelCatalogSnapshot> = eligible_upstream_ids
            .iter()
            .filter(|id| **id != live_snapshot.upstream_id)
            .filter_map(|id| self.fresh_snapshot(*id, now_unix_secs))
            .collect();
        snaps.push(live_snapshot);
        self.merge_snapshots(snaps)
    }

    fn merge_snapshots(&self, mut snaps: Vec<&CodexModelCatalogSnapshot>) -> Option<Value> {
        if snaps.is_empty() {
            return None;
        }

        // Deterministic ordering: broadest plan first, then newest observation,
        // then UUID tie-breaker so base fields are stable across requests.
        snaps.sort_by(|a, b| {
            let pa = cold_start_plan_catalog_priority(self.plan_for(a.upstream_id));
            let pb = cold_start_plan_catalog_priority(self.plan_for(b.upstream_id));
            pb.cmp(&pa)
                .then_with(|| b.observed_at_unix_secs.cmp(&a.observed_at_unix_secs))
                .then_with(|| a.upstream_id.cmp(&b.upstream_id))
        });

        let mut merged_order: Vec<String> = Vec::new();
        let mut merged_by_slug: HashMap<String, Value> = HashMap::new();

        for snap in snaps {
            for entry in &snap.models {
                let key = entry.slug.to_ascii_lowercase();
                if let Some(existing) = merged_by_slug.get_mut(&key) {
                    merge_codex_model_entry(existing, &entry.raw);
                } else {
                    merged_order.push(key.clone());
                    merged_by_slug.insert(key, entry.raw.clone());
                }
            }
        }

        let models: Vec<Value> = merged_order
            .into_iter()
            .filter_map(|key| merged_by_slug.remove(&key))
            .collect();
        if models.is_empty() {
            return None;
        }
        Some(json!({ "models": models }))
    }

    fn fresh_snapshot(
        &self,
        upstream_id: Uuid,
        now_unix_secs: u64,
    ) -> Option<&CodexModelCatalogSnapshot> {
        let snapshot = self.snapshot_for(upstream_id)?;
        if now_unix_secs.saturating_sub(snapshot.observed_at_unix_secs)
            > CODEX_MODEL_CATALOG_MAX_STALENESS_SECS
        {
            return None;
        }
        Some(snapshot)
    }
}

impl CodexModelCatalogSnapshot {
    fn find_model(&self, model: &str) -> Option<&CodexCatalogModelEntry> {
        let target = model.trim();
        if target.is_empty() {
            return None;
        }
        self.models
            .iter()
            .find(|entry| entry.slug.eq_ignore_ascii_case(target))
    }
}

fn normalize_requested_tier(requested: Option<&str>) -> Option<&str> {
    let tier = requested?.trim();
    if tier.is_empty() || tier.eq_ignore_ascii_case("default") || tier.eq_ignore_ascii_case("auto")
    {
        return None;
    }
    Some(tier)
}

fn matches_fence(a: Option<&str>, a_base: &str, b: Option<&str>, b_base: &str) -> bool {
    fn clean(account: Option<&str>) -> Option<&str> {
        account.map(str::trim).filter(|account| !account.is_empty())
    }
    clean(a) == clean(b)
        && a_base.trim().trim_end_matches('/') == b_base.trim().trim_end_matches('/')
}

fn normalize_opt_str(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn normalize_base_url(base_url: &str) -> String {
    base_url.trim().trim_end_matches('/').to_owned()
}

fn extract_service_tiers(value: Option<&Value>) -> Option<Vec<String>> {
    let arr = value?.as_array()?;
    let mut tiers = Vec::with_capacity(arr.len());
    for item in arr {
        let raw_id = match item {
            Value::String(s) => Some(s.as_str()),
            Value::Object(obj) => obj.get("id").and_then(Value::as_str),
            _ => None,
        };
        let Some(clean) = raw_id.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let lower = clean.to_ascii_lowercase();
        if !tiers.iter().any(|existing: &String| existing == &lower) {
            tiers.push(lower);
        }
    }
    Some(tiers)
}

fn merge_codex_model_entry(target: &mut Value, incoming: &Value) {
    let (Some(target_obj), Some(incoming_obj)) = (target.as_object_mut(), incoming.as_object())
    else {
        return;
    };

    // Union `service_tiers` preserving existing wire shape (string or object).
    if let Some(incoming_tiers) = incoming_obj.get("service_tiers").and_then(Value::as_array) {
        match target_obj
            .get_mut("service_tiers")
            .and_then(Value::as_array_mut)
        {
            Some(target_tiers) => {
                for item in incoming_tiers {
                    let Some(incoming_id) = tier_entry_id(item) else {
                        continue;
                    };
                    let already_present = target_tiers.iter().any(|existing| {
                        tier_entry_id(existing)
                            .is_some_and(|id| id.eq_ignore_ascii_case(incoming_id))
                    });
                    if !already_present {
                        target_tiers.push(item.clone());
                    }
                }
            }
            None => {
                target_obj.insert(
                    "service_tiers".to_owned(),
                    Value::Array(incoming_tiers.clone()),
                );
            }
        }
    }

    // Union `available_access_programs` map arrays (e.g. `{"cyber": [...]}`).
    if let Some(incoming_programs) = incoming_obj
        .get("available_access_programs")
        .and_then(Value::as_object)
    {
        match target_obj
            .get_mut("available_access_programs")
            .and_then(Value::as_object_mut)
        {
            Some(target_programs) => {
                merge_access_programs(target_programs, incoming_programs);
            }
            None => {
                target_obj.insert(
                    "available_access_programs".to_owned(),
                    Value::Object(incoming_programs.clone()),
                );
            }
        }
    }

    // Take the larger numeric window if both snapshots provide one.
    for key in ["context_window", "max_context_window"] {
        if let Some(incoming_n) = incoming_obj.get(key).and_then(Value::as_u64) {
            let target_n = target_obj.get(key).and_then(Value::as_u64).unwrap_or(0);
            if incoming_n > target_n {
                target_obj.insert(key.to_owned(), json!(incoming_n));
            }
        }
    }

    // Fill in any fields missing on the target entry without clobbering
    // existing metadata.
    for (k, v) in incoming_obj {
        if !target_obj.contains_key(k) {
            target_obj.insert(k.clone(), v.clone());
        }
    }
}

fn tier_entry_id(item: &Value) -> Option<&str> {
    match item {
        Value::String(s) => Some(s.as_str()),
        Value::Object(obj) => obj.get("id").and_then(Value::as_str),
        _ => None,
    }
    .map(str::trim)
    .filter(|s| !s.is_empty())
}

fn merge_access_programs(target: &mut Map<String, Value>, incoming: &Map<String, Value>) {
    for (k, v) in incoming {
        let Some(incoming_arr) = v.as_array() else {
            target.entry(k.clone()).or_insert_with(|| v.clone());
            continue;
        };
        match target.get_mut(k).and_then(Value::as_array_mut) {
            Some(target_arr) => {
                for item in incoming_arr {
                    if !target_arr.contains(item) {
                        target_arr.push(item.clone());
                    }
                }
            }
            None => {
                target.insert(k.clone(), Value::Array(incoming_arr.clone()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot_from(
        upstream_id: Uuid,
        account_id: Option<&str>,
        base_url: &str,
        observed_at: u64,
        body: Value,
    ) -> CodexModelCatalogSnapshot {
        parse_codex_models_snapshot(
            upstream_id,
            account_id.map(str::to_owned),
            base_url.to_owned(),
            observed_at,
            &body,
        )
        .expect("valid snapshot")
    }

    #[test]
    fn codex_catalog_new_fence_is_not_delayed_by_old_attempt() {
        let id = Uuid::new_v4();
        let mut cache = CodexModelCatalogCache::default();
        cache.upsert_snapshot(snapshot_from(
            id,
            Some("account-a"),
            "https://example.test/codex",
            1_000,
            json!({"models": [{"slug": "test"}]}),
        ));
        cache.record_refresh_attempt(id, Some("account-a"), "https://example.test/codex", 1_001);
        assert!(!cache.should_refresh(
            id,
            Some("account-a"),
            "https://example.test/codex",
            1_002,
            900
        ));
        assert!(cache.should_refresh(
            id,
            Some("account-b"),
            "https://example.test/codex",
            1_002,
            900
        ));
        assert!(cache.should_refresh(
            id,
            Some("account-a"),
            "https://elsewhere.test/codex",
            1_002,
            900
        ));
    }

    #[test]
    fn codex_catalog_changed_slots_keep_fences_and_warm_data() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let base = "https://example.test/codex";
        let mut cache = CodexModelCatalogCache::default();
        let fences = HashMap::from([
            (a, (Some("one".to_owned()), base.to_owned())),
            (b, (Some("two".to_owned()), base.to_owned())),
        ]);
        cache.configure_catalog_slots(HashMap::new(), fences.clone());
        let snapshot = |id, account, observed, model| {
            snapshot_from(
                id,
                Some(account),
                base,
                observed,
                json!({"models": [{"slug": model}]}),
            )
        };
        cache.apply_catalog_change(
            a,
            Some("r1".to_owned()),
            Some(snapshot(a, "one", 100, "model-a")),
        );
        cache.apply_catalog_change(
            b,
            Some("r2".to_owned()),
            Some(snapshot(b, "two", 100, "model-b")),
        );
        assert_eq!(
            cache.classify_candidate(b, "model-b", None, 100),
            CodexCapabilityTier::ModelAndTierSupported
        );
        let union = cache.union_codex_catalog(&[a, b], 100).expect("both warm");
        assert!(union.to_string().contains("model-a"));
        assert!(union.to_string().contains("model-b"));
        let pinned = cache.union_codex_catalog(&[a], 100).expect("pinned warm");
        assert!(!pinned.to_string().contains("model-b"));

        let mut fresh = snapshot(a, "one", 100, "model-fresher");
        fresh.observed_at_unix_millis = Some(100_020);
        cache.apply_catalog_change(a, Some("r3".to_owned()), Some(fresh));
        let mut late = snapshot(a, "one", 100, "model-older");
        late.observed_at_unix_millis = Some(100_010);
        cache.apply_catalog_change(a, Some("r4".to_owned()), Some(late));
        cache.apply_catalog_change(a, Some("r5".to_owned()), None);
        let mut empty = snapshot(a, "one", 101, "discarded");
        empty.models.clear();
        cache.apply_catalog_change(a, Some("empty".to_owned()), Some(empty));
        cache.apply_catalog_change(
            a,
            Some("r6".to_owned()),
            Some(snapshot(b, "two", 101, "wrong-key")),
        );
        cache.apply_catalog_change(
            a,
            Some("r7".to_owned()),
            Some(snapshot(a, "changed", 101, "wrong-account")),
        );
        assert_eq!(
            cache.classify_candidate(a, "model-fresher", None, 101),
            CodexCapabilityTier::ModelAndTierSupported
        );

        let mut rebuilt = cache.clone();
        rebuilt.configure_catalog_slots(HashMap::new(), fences);
        assert!(rebuilt.snapshot_for(a).is_some());
        rebuilt.configure_catalog_slots(
            HashMap::new(),
            HashMap::from([(
                a,
                (
                    Some("one".to_owned()),
                    "https://different.test/codex".to_owned(),
                ),
            )]),
        );
        assert!(rebuilt.snapshot_for(a).is_none());
        assert!(rebuilt.snapshot_for(b).is_none());
        assert_eq!(rebuilt.catalog_revisions(None), vec![(a, None)]);

        cache.apply_catalog_change(a, None, None);
        assert_eq!(
            cache.classify_candidate(a, "model-fresher", None, 101),
            CodexCapabilityTier::Unknown
        );
        assert!(cache.snapshot_for(b).is_some());
    }

    #[test]
    fn cold_start_plan_seed_classifies_service_tiers_only() {
        let mut cache = CodexModelCatalogCache::default();
        let pro = Uuid::new_v4();
        let prolite = Uuid::new_v4();
        let team = Uuid::new_v4();
        let enterprise = Uuid::new_v4();
        let unknown = Uuid::new_v4();

        cache.set_plan(pro, Some("pro".to_owned()));
        cache.set_plan(prolite, Some("prolite".to_owned()));
        cache.set_plan(team, Some("team".to_owned()));
        cache.set_plan(enterprise, Some("enterprise".to_owned()));

        // Ultrafast request on cold start uses plan_type seed.
        assert_eq!(
            cache.classify_candidate(pro, "gpt-6.2-sol", Some("ultrafast"), 1000),
            CodexCapabilityTier::ModelAndTierSupported
        );
        assert_eq!(
            cache.classify_candidate(prolite, "gpt-6.2-sol", Some("ultrafast"), 1000),
            CodexCapabilityTier::ModelSupported
        );
        assert_eq!(
            cache.classify_candidate(team, "gpt-6.2-sol", Some("ultrafast"), 1000),
            CodexCapabilityTier::ModelSupported
        );
        assert_eq!(
            cache.classify_candidate(enterprise, "gpt-6.2-sol", Some("ultrafast"), 1000),
            CodexCapabilityTier::Unknown
        );
        assert_eq!(
            cache.classify_candidate(unknown, "gpt-6.2-sol", Some("ultrafast"), 1000),
            CodexCapabilityTier::Unknown
        );

        // Standard/default requests stay Unknown on cold start (never mark model unsupported).
        assert_eq!(
            cache.classify_candidate(prolite, "gpt-6.2-sol", None, 1000),
            CodexCapabilityTier::Unknown
        );
        assert_eq!(
            cache.classify_candidate(prolite, "gpt-6.2-sol", Some("default"), 1000),
            CodexCapabilityTier::Unknown
        );
    }

    #[test]
    fn warm_snapshot_overrides_cold_start_seed_in_both_directions() {
        let mut cache = CodexModelCatalogCache::default();
        let prolite = Uuid::new_v4();
        let pro = Uuid::new_v4();
        cache.set_plan(prolite, Some("prolite".to_owned()));
        cache.set_plan(pro, Some("pro".to_owned()));

        // Prolite actually advertises ultrafast in live snapshot -> overrides negative seed.
        cache.upsert_snapshot(snapshot_from(
            prolite,
            Some("acct-1"),
            "https://chatgpt.com/backend-api/codex",
            1000,
            json!({
                "models": [
                    {"slug": "gpt-6.2-sol", "service_tiers": ["priority", "ultrafast"]}
                ]
            }),
        ));
        assert_eq!(
            cache.classify_candidate(prolite, "gpt-6.2-sol", Some("ultrafast"), 1010),
            CodexCapabilityTier::ModelAndTierSupported
        );
        assert!(!cache.is_tier_known_unsupported(prolite, "gpt-6.2-sol", "ultrafast", 1010));

        // Pro snapshot omits ultrafast for a model -> overrides positive seed.
        cache.upsert_snapshot(snapshot_from(
            pro,
            Some("acct-2"),
            "https://chatgpt.com/backend-api/codex",
            1000,
            json!({
                "models": [
                    {"slug": "gpt-6.2-sol", "service_tiers": ["priority"]}
                ]
            }),
        ));
        assert_eq!(
            cache.classify_candidate(pro, "gpt-6.2-sol", Some("ultrafast"), 1010),
            CodexCapabilityTier::ModelSupported
        );
        assert!(cache.is_tier_known_unsupported(pro, "gpt-6.2-sol", "ultrafast", 1010));
        // Unlisted model in warm snapshot -> ModelUnsupported.
        assert_eq!(
            cache.classify_candidate(pro, "gpt-9.9-preview", Some("ultrafast"), 1010),
            CodexCapabilityTier::ModelUnsupported
        );
    }

    #[test]
    fn snapshot_fencing_rejects_out_of_order_and_replaces_on_account_change() {
        let mut cache = CodexModelCatalogCache::default();
        let id = Uuid::new_v4();
        let snap_new = snapshot_from(
            id,
            Some("acct-a"),
            "https://chatgpt.com/backend-api/codex",
            2000,
            json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority", "ultrafast"]}]}),
        );
        let snap_old = snapshot_from(
            id,
            Some("acct-a"),
            "https://chatgpt.com/backend-api/codex",
            1500,
            json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority"]}]}),
        );
        assert!(cache.upsert_snapshot(snap_new));
        assert!(!cache.upsert_snapshot(snap_old));
        assert_eq!(
            cache.classify_candidate(id, "gpt-6.2-sol", Some("ultrafast"), 2010),
            CodexCapabilityTier::ModelAndTierSupported
        );

        // Account change replaces even with an earlier timestamp.
        let snap_replaced = snapshot_from(
            id,
            Some("acct-b"),
            "https://chatgpt.com/backend-api/codex",
            1800,
            json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority"]}]}),
        );
        assert!(cache.upsert_snapshot(snap_replaced));
        assert_eq!(
            cache.classify_candidate(id, "gpt-6.2-sol", Some("ultrafast"), 2010),
            CodexCapabilityTier::ModelSupported
        );
    }

    #[test]
    fn union_merges_models_service_tiers_and_unknown_metadata_deterministically() {
        let mut cache = CodexModelCatalogCache::default();
        let pro = Uuid::new_v4();
        let prolite = Uuid::new_v4();
        cache.set_plan(pro, Some("pro".to_owned()));
        cache.set_plan(prolite, Some("prolite".to_owned()));

        cache.upsert_snapshot(snapshot_from(
            pro,
            Some("acct-pro"),
            "https://chatgpt.com/backend-api/codex",
            1000,
            json!({
                "models": [
                    {
                        "slug": "gpt-6.2-sol",
                        "display_name": "GPT-6.2 Sol",
                        "context_window": 400000,
                        "service_tiers": ["priority", "ultrafast"],
                        "available_access_programs": {"cyber": ["tier1"]},
                        "custom_flag": true
                    },
                    {
                        "slug": "gpt-6.2-pro-only",
                        "service_tiers": ["ultrafast"]
                    }
                ]
            }),
        ));
        cache.upsert_snapshot(snapshot_from(
            prolite,
            Some("acct-prolite"),
            "https://chatgpt.com/backend-api/codex",
            1005,
            json!({
                "models": [
                    {
                        "slug": "gpt-6.2-sol",
                        "context_window": 272000,
                        "service_tiers": ["priority"],
                        "available_access_programs": {"cyber": ["tier2"]},
                        "extra_from_prolite": "kept"
                    },
                    {
                        "slug": "gpt-6.1-mini",
                        "service_tiers": ["priority"]
                    }
                ]
            }),
        ));

        let merged = cache
            .union_codex_catalog(&[prolite, pro], 1010)
            .expect("union catalog");
        let models = merged["models"].as_array().expect("models array");
        let slugs: Vec<&str> = models.iter().filter_map(|m| m["slug"].as_str()).collect();
        assert_eq!(
            slugs,
            vec!["gpt-6.2-sol", "gpt-6.2-pro-only", "gpt-6.1-mini"]
        );

        let sol = &models[0];
        assert_eq!(sol["service_tiers"], json!(["priority", "ultrafast"]));
        assert_eq!(sol["context_window"], json!(400000));
        assert_eq!(sol["custom_flag"], json!(true));
        assert_eq!(sol["extra_from_prolite"], json!("kept"));
        assert_eq!(
            sol["available_access_programs"]["cyber"],
            json!(["tier1", "tier2"])
        );

        // Scoping to prolite alone excludes pro-only model and ultrafast tier.
        let prolite_only = cache
            .union_codex_catalog(&[prolite], 1010)
            .expect("prolite catalog");
        let prolite_models = prolite_only["models"].as_array().expect("models");
        assert_eq!(prolite_models.len(), 2);
        assert_eq!(prolite_models[0]["service_tiers"], json!(["priority"]));

        // Mixed warm + cold pool must NOT serve a partial union as authoritative.
        let cold_pro = Uuid::new_v4();
        assert!(
            cache
                .union_codex_catalog(&[prolite, cold_pro], 1010)
                .is_none()
        );
    }

    #[test]
    fn detect_plan_seed_drift_flags_both_directions() {
        let id = Uuid::new_v4();
        let unexpected_ultrafast = snapshot_from(
            id,
            None,
            "https://chatgpt.com/backend-api/codex",
            1000,
            json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority", "ultrafast"]}]}),
        );
        let drifts = detect_plan_seed_drift(Some("prolite"), &unexpected_ultrafast);
        assert_eq!(
            drifts,
            vec![PlanSeedDrift {
                plan: "prolite".to_owned(),
                service_tier: "ultrafast",
                seed_expected: false,
                observed: true,
            }]
        );

        let missing_ultrafast = snapshot_from(
            id,
            None,
            "https://chatgpt.com/backend-api/codex",
            1000,
            json!({"models": [{"slug": "gpt-6.2-sol", "service_tiers": ["priority"]}]}),
        );
        let drifts = detect_plan_seed_drift(Some("pro"), &missing_ultrafast);
        assert_eq!(
            drifts,
            vec![PlanSeedDrift {
                plan: "pro".to_owned(),
                service_tier: "ultrafast",
                seed_expected: true,
                observed: false,
            }]
        );
    }
}
