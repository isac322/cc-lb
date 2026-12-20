use super::*;
use cc_lb_control::model_support::{ModelSupport, Support};

// Generated from the pinned client's image request contract. It names the
// model the subscription adapter can select, not the backend's current weights.
const CODEX_IMAGE_MODEL: &str = include_str!("../openai_compat/codex_image_model.txt");

#[derive(Default)]
pub(super) struct Eligibility {
    pub(super) excluded: Vec<Uuid>,
    unknown: Vec<Uuid>,
    confirmed: Vec<Uuid>,
}

impl Eligibility {
    /// Called before routing filters, including for a single candidate.
    /// Materialize only the decisions needed across retries, never the body.
    pub(super) fn filter(
        view: &DynamicView,
        ctx: &RequestContext,
        body: Option<&Value>,
        candidates: &mut Vec<UpstreamCandidate>,
        now: u64,
    ) -> Self {
        let mut result = Self::default();
        if ctx.codex_backend || candidates.is_empty() {
            return result;
        }
        let model = ctx.canonical_model_id.as_str();
        let path = ctx.path.as_str();
        let image =
            matches!(path, "/v1/images/generations" | "/v1/images/edits") && !model.is_empty();
        let codex = matches!(
            path,
            "/v1/responses" | "/v1/responses/compact" | "/v1/chat/completions"
        ) && candidates
            .iter()
            .any(|c| c.kind == CandidateUpstreamKind::OpenaiOauth)
            && !model.is_empty();
        let catalog = codex.then(|| view.codex_model_catalog_cache.read());
        candidates.retain(|candidate| {
            let id = candidate.upstream_id;
            let Some(record) = view.upstream_by_id(id) else {
                return false;
            };
            let mut decision = view.model_support.assess(record, model, path, body, now);
            if record.kind == StorageUpstreamKind::OpenaiOauth
                && decision != Some(Support::Unsupported)
            {
                if image {
                    decision = Some(if model == CODEX_IMAGE_MODEL.trim() {
                        Support::Supported
                    } else {
                        Support::Unsupported
                    });
                } else if let Some(cache) = &catalog
                    && cache.has_fresh_snapshot(id, now)
                    && let Some(snapshot) = cache.snapshot_for(id)
                {
                    decision = Some(
                        snapshot
                            .models
                            .iter()
                            .find(|entry| entry.slug == model)
                            .map_or(Support::Unknown, |entry| {
                                ModelSupport::codex_entry(&entry.raw, path, body)
                            }),
                    );
                }
            }
            match decision {
                Some(Support::Unsupported) => {
                    result.excluded.push(id);
                    return false;
                }
                Some(Support::Supported) => result.confirmed.push(id),
                Some(Support::Unknown) => result.unknown.push(id),
                None => (),
            }
            true
        });
        result
    }

    /// A missing snapshot does not demote a subscription. Only compare
    /// published evidence after owner, quota, and availability constraints.
    pub(super) fn prefer(
        &self,
        candidates: &mut Vec<UpstreamCandidate>,
        usable: impl Fn(&UpstreamCandidate) -> bool,
    ) -> Option<Vec<UpstreamCandidate>> {
        if self.unknown.is_empty() || self.confirmed.is_empty() {
            return None;
        }
        // Listing a model on a paid endpoint cannot establish that a
        // subscription lacks access to an alias. Compare within each pool.
        let mut subscription = false;
        let mut api = false;
        for candidate in candidates.iter() {
            let confirmed = match candidate.kind.credential_kind() {
                CredentialKind::Oauth => &mut subscription,
                CredentialKind::ApiKey => &mut api,
            };
            if !*confirmed && self.confirmed.contains(&candidate.upstream_id) && usable(candidate) {
                *confirmed = true;
            }
        }
        let demote = |candidate: &UpstreamCandidate| {
            let has_peer = match candidate.kind.credential_kind() {
                CredentialKind::Oauth => subscription,
                CredentialKind::ApiKey => api,
            };
            has_peer && self.unknown.contains(&candidate.upstream_id)
        };
        if !candidates.iter().any(demote) {
            return None;
        }
        let all = candidates.clone();
        candidates.retain(|c| !demote(c));
        Some(all)
    }
}
