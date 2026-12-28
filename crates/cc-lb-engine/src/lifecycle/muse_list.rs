//! Muse list responses, reduced to what the calling principal owns.

use super::*;
use crate::muse::listing::{self, Owner};

/// The dispatched list request, kept to read past other principals' entries.
pub(super) struct MuseListRequest<'a> {
    pub(super) auth: &'a crate::authn_rail::Authenticated,
    pub(super) ctx: &'a RequestContext,
    pub(super) principal: &'a Principal,
    pub(super) routed: &'a RoutedUpstream<'a>,
    pub(super) signer: Arc<dyn Signer>,
    pub(super) cache_metadata: &'a RequestCacheMetadata,
}

const UNRESOLVED: (StatusCode, &str) = (
    StatusCode::SERVICE_UNAVAILABLE,
    UPSTREAM_AFFINITY_UNAVAILABLE_MESSAGE,
);

impl Lifecycle {
    /// Filters `page`, reading a bounded number of further pages while the
    /// caller owns nothing and would have no ID to continue from.
    pub(super) async fn owned_muse_page(
        &self,
        store: &dyn UpstreamAffinityStore,
        owner: Owner<'_>,
        kind: UpstreamAffinityKind,
        mut page: Value,
        request: Option<&MuseListRequest<'_>>,
    ) -> Result<Bytes, (StatusCode, &'static str)> {
        let mut skipped = 0;
        while let Some(after) = listing::retain_owned(store, &owner, kind, &mut page)
            .await
            .ok_or(UNRESOLVED)?
        {
            if skipped == listing::MAX_SKIPPED_PAGES {
                return Err((StatusCode::CONFLICT, MUSE_LIST_TOO_LONG_MESSAGE));
            }
            skipped += 1;
            page = self
                .muse_list_page_after(request.ok_or(UNRESOLVED)?, kind, &after)
                .await
                .ok_or(UNRESOLVED)?;
        }
        if skipped > 0
            && let Some(request) = request
        {
            listing::restore_limit(kind, request.ctx.query.as_deref(), &mut page);
        }
        listing::into_bytes(page).ok_or(UNRESOLVED)
    }

    async fn muse_list_page_after(
        &self,
        request: &MuseListRequest<'_>,
        kind: UpstreamAffinityKind,
        after: &str,
    ) -> Option<Value> {
        let mut ctx = request.ctx.clone();
        ctx.query = Some(listing::skip_query(kind, ctx.query.as_deref(), after));
        // Part of the client's one request, so it reports no attempt of its own.
        let response = self
            .run_upstream_attempt(
                request.auth,
                None,
                &ctx,
                None,
                request.principal,
                request.routed,
                Arc::clone(&request.signer),
                None,
                &mut AttemptTimings::default(),
                &mut None,
                request.cache_metadata,
                &Arc::new(tokio::sync::OnceCell::new()),
            )
            .await
            .ok()?
            .response;
        if !response.status().is_success() {
            return None;
        }
        let (parts, body) = response.into_parts();
        let body = axum::body::to_bytes(body, self.config.max_buffered_response_bytes)
            .await
            .ok()?;
        let budget = decompression_output_budget_bytes(self.config.messages_body_cap_bytes);
        match decode_full_body(&parts.headers, &body, budget).ok()? {
            Some(plaintext) => sonic_rs::from_slice(plaintext.as_ref()).ok(),
            None => sonic_rs::from_slice(&body).ok(),
        }
    }
}
