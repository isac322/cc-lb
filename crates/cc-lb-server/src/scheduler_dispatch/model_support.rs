use std::collections::HashMap;
use std::time::Duration;

use ::http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue, USER_AGENT};
use ::http::{HeaderMap, Method, Request, StatusCode};
use bytes::Bytes;
use cc_lb_aead::OAuthTokenBundle;
use cc_lb_clock::unix_secs;
use cc_lb_config::Config;
use cc_lb_control::DynamicView;
use cc_lb_control::model_support::{ListedModel, parse_vertex_catalog};
use cc_lb_domain::{CredentialKind, CredentialMode, Principal, PrincipalKind, Upstream};
use cc_lb_oauth_protocol::{GeminiOAuthOperation, GeminiOAuthProfile, resolve_gemini_oauth_target};
use cc_lb_storage_api::{UpstreamKind, UpstreamRecord, UpstreamStore};
use cc_lb_upstream::{
    DialectError, DialectShapeContext, ShapedRequest, ShapedRequestBuilder, UpstreamDialect,
    shape_request, sign_request, upstream_request_url,
};
use futures_util::{StreamExt as _, stream::FuturesUnordered};
use http_body_util::Full;
use serde_json::Value;
use tokio::sync::Notify;
use url::Url;
use uuid::Uuid;

use super::SchedulerDispatch;
use super::http::{UsageFetchResponse, decrypt_bundle, fetch_model_evidence, upstream_base_url};

// Allow the default 300-second API-key cadence to absorb its scheduling jitter.
const MIN_REFRESH_INTERVAL_SECS: u64 = 240;
const MAX_CATALOG_PAGES: usize = 4;
// Publisher model entries are large, so Vertex is read in smaller pages.
const MAX_VERTEX_CATALOG_PAGES: usize = 16;
const MAX_CATALOG_CURSOR_BYTES: usize = 2048;
const MAX_CONCURRENT_PROBES: usize = 4;
const CANDIDATE_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Default)]
pub(super) struct ModelSupportTicks {
    pub(super) api_key: Notify,
    pub(super) oauth: Notify,
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Attempt {
    revision: u64,
    owner_epoch: u64,
    oauth_generation: u64,
    retry_at: u64,
}

impl Attempt {
    fn new(upstream: &UpstreamRecord, now: u64) -> Self {
        Self {
            revision: upstream.revision,
            owner_epoch: upstream.owner_epoch,
            oauth_generation: upstream.oauth_token_generation,
            retry_at: now.saturating_add(MIN_REFRESH_INTERVAL_SECS),
        }
    }

    fn still_waiting(self, upstream: &UpstreamRecord, now: u64) -> bool {
        self.retry_at > now
            && self.revision == upstream.revision
            && self.owner_epoch == upstream.owner_epoch
            && self.oauth_generation == upstream.oauth_token_generation
    }
}

impl SchedulerDispatch {
    // The regular usage cron signals this worker without waiting for catalog I/O.
    // Notify coalesces backlogged ticks; both kinds share the same concurrency budget.
    pub(super) async fn run_model_support_refresh(self) {
        let mut attempted = HashMap::new();
        loop {
            let kind = tokio::select! {
                _ = self.cancel.cancelled() => return,
                _ = self.model_support_ticks.api_key.notified() => CredentialKind::ApiKey,
                _ = self.model_support_ticks.oauth.notified() => CredentialKind::Oauth,
            };
            let batch = self.refresh_model_support_batch(kind, &mut attempted);
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => return,
                _ = batch => {},
            }
        }
    }

    async fn refresh_model_support_batch(
        &self,
        kind: CredentialKind,
        attempted: &mut HashMap<Uuid, Attempt>,
    ) {
        let view = self.dynamic_view.load();
        let view = view.as_ref();
        let tick_started = unix_secs(self.clock.now());
        attempted.retain(|_, attempt| attempt.retry_at > tick_started);
        // Pull the next due candidate only when a concurrency slot is free.
        let candidates = view.upstreams_snapshot().iter().filter(|upstream| {
            if upstream.kind.credential_kind() != kind || !eligible(view, upstream) {
                return false;
            }
            if attempted
                .get(&upstream.id)
                .is_some_and(|attempt| attempt.still_waiting(upstream, tick_started))
            {
                return false;
            }
            attempted.insert(
                upstream.id,
                Attempt::new(upstream, unix_secs(self.clock.now())),
            );
            true
        });
        let mut running = FuturesUnordered::new();
        for upstream in candidates {
            if running.len() == MAX_CONCURRENT_PROBES {
                let _ = running.next().await;
            }
            running.push(tokio::time::timeout(
                CANDIDATE_TIMEOUT,
                self.refresh_upstream_model_support(view, upstream),
            ));
        }
        while running.next().await.is_some() {}
    }

    pub(super) async fn refresh_upstream_model_support(
        &self,
        view: &DynamicView,
        upstream: &UpstreamRecord,
    ) {
        let base = || upstream_base_url(upstream).ok().filter(valid_catalog_url);
        if upstream.kind.credential_kind() == CredentialKind::Oauth {
            if !self.model_support_target_is_current(upstream).await {
                return;
            }
            let Ok(bundle) = decrypt_bundle(upstream, &self.aead) else {
                return;
            };
            if bundle.access_token.trim().is_empty()
                || bundle.expires_at_unix_secs <= unix_secs(self.clock.now())
            {
                return;
            }
            let base = base();
            let base = base.as_ref();
            let bundle = &bundle;
            if upstream.kind == UpstreamKind::MuseOauth {
                let Some(base) = base else {
                    return;
                };
                let mut listings = [None, None];
                for (listing, path) in listings.iter_mut().zip(MUSE_CATALOG_PATHS) {
                    if !self.model_support_target_is_current(upstream).await {
                        return;
                    }
                    let Some(request) = muse_oauth_catalog_request(base, path, bundle) else {
                        return;
                    };
                    *listing = fetch_complete_catalog(upstream.kind, |_| {
                        fetch_model_evidence(&self.http, request.clone(), &self.cancel)
                    })
                    .await
                    .and_then(|(_, body)| body);
                }
                let [models, client] = listings;
                if let Some(body) = merge_muse_catalogs(models, client) {
                    self.observe_model_support(view, upstream, &body, EvidenceKind::Catalog)
                        .await;
                }
                return;
            }
            let result = fetch_complete_catalog(upstream.kind, move |query| async move {
                if bundle.expires_at_unix_secs <= unix_secs(self.clock.now())
                    || !self.model_support_target_is_current(upstream).await
                {
                    return None;
                }
                let request =
                    oauth_catalog_request(&self.config, upstream, base, bundle, query.as_deref())?;
                fetch_model_evidence(&self.http, request, &self.cancel).await
            })
            .await;
            if let Some((_, Some(body))) = result {
                self.observe_model_support(view, upstream, &body, EvidenceKind::Catalog)
                    .await;
            }
            return;
        }
        if upstream.kind == UpstreamKind::VertexCredential {
            self.refresh_vertex_location_catalogs(view, upstream).await;
            return;
        }
        let Some(base) = base() else {
            return;
        };
        let direct = match upstream.kind {
            UpstreamKind::AnthropicApiKey => Upstream::AnthropicDirect {
                base_url: upstream.base_url.clone(),
            },
            UpstreamKind::OpenaiApiKey => Upstream::OpenaiDirect {
                base_url: upstream.base_url.clone(),
            },
            UpstreamKind::GeminiApiKey => Upstream::GeminiDirect {
                base_url: upstream.base_url.clone(),
            },
            UpstreamKind::XaiApiKey => Upstream::XaiDirect {
                base_url: upstream.base_url.clone(),
            },
            UpstreamKind::MuseApiKey => Upstream::MuseDirect {
                base_url: upstream.base_url.clone(),
            },
            _ => return,
        };
        let path = if upstream.kind == UpstreamKind::GeminiApiKey {
            "/v1beta/models"
        } else {
            "/v1/models"
        };
        if self.model_catalog_scope_denied(upstream, path) {
            return;
        }
        let factory = view
            .signer_factory
            .with_router_choice(upstream.name.clone());
        let Ok(signer) = factory.build(&direct).await else {
            return;
        };
        let signer_ref = signer.as_ref();
        let target = &base;
        let direct = &direct;
        let result = fetch_complete_catalog(upstream.kind, move |query| async move {
            if self.model_catalog_scope_denied(upstream, path)
                || !self.model_support_target_is_current(upstream).await
            {
                return None;
            }
            let request = signed_catalog_get(
                signer_ref,
                direct,
                upstream,
                target,
                path,
                query.as_deref(),
                || !self.model_catalog_scope_denied(upstream, path),
            )
            .await?;
            // Signing can mint a WIF token and publish a newly restricted grant.
            if !self.model_support_target_is_current(upstream).await
                || self.model_catalog_scope_denied(upstream, path)
            {
                return None;
            }
            fetch_model_evidence(&self.http, request, &self.cancel).await
        })
        .await;
        if upstream.kind == UpstreamKind::MuseApiKey {
            let models = result.and_then(|(_, body)| body);
            let client = if self.model_support_target_is_current(upstream).await
                && let Some(request) = signed_catalog_get(
                    signer_ref,
                    direct,
                    upstream,
                    target,
                    MUSE_CATALOG_PATHS[1],
                    None,
                    || true,
                )
                .await
            {
                fetch_complete_catalog(upstream.kind, |_| {
                    fetch_model_evidence(&self.http, request.clone(), &self.cancel)
                })
                .await
                .and_then(|(_, body)| body)
            } else {
                None
            };
            if let Some(body) = merge_muse_catalogs(models, client) {
                self.observe_model_support(view, upstream, &body, EvidenceKind::Catalog)
                    .await;
            }
            return;
        }
        let Some((status, body)) = result else {
            return;
        };
        if let Some(body) = body {
            self.observe_model_support(view, upstream, &body, EvidenceKind::Catalog)
                .await;
        }
        // Only the native inference origin implements personal key ACL discovery.
        // Do not ask a third-party gateway to report key permissions.
        if upstream.kind != UpstreamKind::XaiApiKey
            || !cc_lb_pricing::is_trusted_xai_catalog_base_url(&base)
            || !(status.is_success()
                || matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND))
            || !self.model_support_target_is_current(upstream).await
        {
            return;
        }
        if let Some(request) = signed_catalog_get(
            signer_ref,
            direct,
            upstream,
            target,
            "/v1/api-key",
            None,
            || true,
        )
        .await
            && let Some(response) = fetch_model_evidence(&self.http, request, &self.cancel).await
            && response.status.is_success()
            && let Ok(body) = serde_json::from_slice::<Value>(&response.body)
        {
            self.observe_model_support(view, upstream, &body, EvidenceKind::XaiAcl)
                .await;
        }
    }

    /// Reads the publisher catalog of every allowed location. A location that
    /// fails keeps its previous evidence and does not affect the others.
    async fn refresh_vertex_location_catalogs(
        &self,
        view: &DynamicView,
        upstream: &UpstreamRecord,
    ) {
        let mut locations = view.vertex_location_records(upstream.id).iter();
        let mut running = FuturesUnordered::new();
        loop {
            while running.len() < MAX_CONCURRENT_PROBES
                && let Some(record) = locations.next()
            {
                running.push(self.fetch_vertex_location_catalog(view, record));
            }
            let Some(catalog) = running.next().await else {
                return;
            };
            let Some((location, models)) = catalog else {
                continue;
            };
            if !self.model_support_target_is_current(upstream).await {
                return;
            }
            view.model_support.observe_location_catalog(
                upstream,
                location,
                models,
                unix_secs(self.clock.now()),
            );
            self.persist_model_support(view, upstream).await;
        }
    }

    async fn fetch_vertex_location_catalog<'v>(
        &self,
        view: &DynamicView,
        record: &'v UpstreamRecord,
    ) -> Option<(&'v str, Vec<ListedModel>)> {
        const PATH: &str = "/v1beta/models";
        let config = record.vertex.as_ref()?;
        let location = config.locations().next()?;
        let base = match &record.base_url {
            Some(base) => base.clone(),
            None => Url::parse(&cc_lb_domain::vertex::origin(&config.target)).ok()?,
        };
        let base = &base;
        let direct = &Upstream::GeminiDirect {
            base_url: Some(base.clone()),
        };
        let signer = view
            .signer_factory
            .with_router_choice(record.name.clone())
            .build_for_vertex_location(direct, location)
            .await
            .ok()?;
        let signer = signer.as_ref();
        let (_, body) = fetch_complete_catalog(record.kind, move |query| async move {
            if !self.model_support_target_is_current(record).await {
                return None;
            }
            let request =
                signed_catalog_get(signer, direct, record, base, PATH, query.as_deref(), || {
                    true
                })
                .await?;
            fetch_model_evidence(&self.http, request, &self.cancel).await
        })
        .await?;
        Some((location, parse_vertex_catalog(&body?)?))
    }

    fn model_catalog_scope_denied(&self, upstream: &UpstreamRecord, path: &str) -> bool {
        upstream.credential_mode == CredentialMode::Wif
            && self.dynamic_view.load().model_support.scope_denies(
                upstream,
                path,
                unix_secs(self.clock.now()),
            )
    }

    async fn model_support_target_is_current(&self, upstream: &UpstreamRecord) -> bool {
        !self.cancel.is_cancelled()
            && UpstreamStore::get_by_id(self.storage.as_ref(), upstream.id)
                .await
                .ok()
                .flatten()
                .is_some_and(|live| {
                    same_binding(upstream, &live) && eligible(&self.dynamic_view.load(), &live)
                })
    }

    async fn observe_model_support(
        &self,
        view: &DynamicView,
        upstream: &UpstreamRecord,
        body: &Value,
        kind: EvidenceKind,
    ) {
        if !self.model_support_target_is_current(upstream).await {
            return;
        }
        let now = unix_secs(self.clock.now());
        match kind {
            EvidenceKind::Catalog => view.model_support.observe_catalog(upstream, body, now),
            EvidenceKind::XaiAcl => view.model_support.observe_xai_acl(upstream, body, now),
        }
        self.persist_model_support(view, upstream).await;
    }

    async fn persist_model_support(&self, view: &DynamicView, upstream: &UpstreamRecord) {
        if cc_lb_control::model_support::persist(
            self.storage.as_ref(),
            upstream,
            &view.model_support,
        )
        .await
        .is_err()
        {
            tracing::warn!(upstream_id = %upstream.id, "model support observation could not be stored");
        }
    }
}

enum EvidenceKind {
    Catalog,
    XaiAcl,
}

#[derive(Clone, Copy)]
enum Pagination {
    Anthropic,
    Gemini,
    Vertex,
}

impl Pagination {
    fn for_kind(kind: UpstreamKind) -> Option<Self> {
        match kind {
            UpstreamKind::AnthropicApiKey | UpstreamKind::AnthropicOauth => Some(Self::Anthropic),
            UpstreamKind::GeminiApiKey => Some(Self::Gemini),
            UpstreamKind::VertexCredential => Some(Self::Vertex),
            UpstreamKind::OpenaiApiKey
            | UpstreamKind::OpenaiOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::VertexApiKey
            | UpstreamKind::XaiApiKey
            | UpstreamKind::XaiOauth
            | UpstreamKind::MuseApiKey
            | UpstreamKind::MuseOauth => None,
        }
    }

    fn query(self, cursor: Option<&str>) -> String {
        let (size, limit, name) = match self {
            Self::Anthropic => ("limit", "1000", "after_id"),
            Self::Gemini => ("pageSize", "1000", "pageToken"),
            Self::Vertex => ("pageSize", "100", "pageToken"),
        };
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair(size, limit);
        if let Some(cursor) = cursor {
            query.append_pair(name, cursor);
        }
        query.finish()
    }

    fn rows(self) -> &'static str {
        match self {
            Self::Anthropic => "data",
            Self::Gemini => "models",
            Self::Vertex => "publisherModels",
        }
    }

    fn max_pages(self) -> usize {
        match self {
            Self::Anthropic | Self::Gemini => MAX_CATALOG_PAGES,
            Self::Vertex => MAX_VERTEX_CATALOG_PAGES,
        }
    }
}

fn catalog_cursor(pagination: Option<Pagination>, body: &Value) -> Result<Option<&str>, ()> {
    let more = match body.get("has_more") {
        Some(value) => value.as_bool().ok_or(())?,
        None => false,
    };
    let google = match body.get("nextPageToken") {
        Some(value) if !value.is_null() => value.as_str().ok_or(())?,
        _ => "",
    };
    let cursor = match (pagination, more, google.is_empty()) {
        (_, false, true) => return Ok(None),
        (Some(Pagination::Anthropic), true, true) => {
            body.get("last_id").and_then(Value::as_str).ok_or(())?
        }
        (Some(Pagination::Gemini | Pagination::Vertex), false, false) => google,
        _ => return Err(()),
    };
    if cursor.trim().is_empty() || cursor.len() > MAX_CATALOG_CURSOR_BYTES {
        return Err(());
    }
    Ok(Some(cursor))
}

/// Follow only opaque cursor values, never provider-supplied URLs. Requests are
/// rebuilt against the same destination and credentials for every page.
async fn fetch_complete_catalog<Fut>(
    kind: UpstreamKind,
    mut fetch: impl FnMut(Option<String>) -> Fut,
) -> Option<(StatusCode, Option<Value>)>
where
    Fut: Future<Output = Option<UsageFetchResponse>> + Send,
{
    let pagination = Pagination::for_kind(kind);
    let mut query = pagination.map(|paging| paging.query(None));
    let mut seen = Vec::new();
    let mut catalog: Option<Value> = None;
    for _ in 0..pagination.map_or(1, Pagination::max_pages) {
        let response = fetch(query.take()).await?;
        if !response.status.is_success() {
            return catalog.is_none().then_some((response.status, None));
        }
        let mut page: Value = serde_json::from_slice(&response.body).ok()?;
        if !page.is_object() || page.get("error").is_some_and(|error| !error.is_null()) {
            return None;
        }
        let next = catalog_cursor(pagination, &page).ok()?.map(str::to_owned);
        if let Some(paging) = pagination {
            let field = paging.rows();
            let rows = page.get_mut(field)?.as_array_mut()?;
            if let Some(accumulated) = catalog.as_mut() {
                accumulated.get_mut(field)?.as_array_mut()?.append(rows);
            } else {
                catalog = Some(page);
            }
        } else {
            // Any partial page without a documented cursor contract was rejected above.
            return Some((response.status, Some(page)));
        }
        let Some(cursor) = next else {
            let mut complete = catalog?;
            let object = complete.as_object_mut()?;
            object.remove("has_more");
            object.remove("nextPageToken");
            return Some((response.status, Some(complete)));
        };
        if seen.contains(&cursor) {
            return None;
        }
        query = Some(pagination?.query(Some(&cursor)));
        seen.push(cursor);
    }
    None
}

fn eligible(view: &DynamicView, upstream: &UpstreamRecord) -> bool {
    upstream.enabled
        && upstream.deleted_at_unix_secs.is_none()
        && !cc_lb_storage_api::upstream::credential_failure_is_terminal_for_mode(
            upstream.kind,
            upstream.credential_mode,
            upstream.last_apply_error.as_deref(),
        )
        && match upstream.kind {
            // Codex has its own catalog refresh. Google rejects catalog reads
            // that carry an API key.
            UpstreamKind::OpenaiOauth | UpstreamKind::VertexApiKey => false,
            // Only a choice between locations needs the catalog.
            UpstreamKind::VertexCredential => {
                (upstream.credential_mode == CredentialMode::Wif
                    || upstream.api_key_ciphertext.is_some())
                    && upstream
                        .vertex
                        .as_ref()
                        .is_some_and(|config| !config.fallback_locations.is_empty())
            }
            UpstreamKind::AnthropicOauth
            | UpstreamKind::GeminiOauth
            | UpstreamKind::XaiOauth
            | UpstreamKind::MuseOauth => upstream.oauth_credentials.is_some(),
            UpstreamKind::AnthropicApiKey
            | UpstreamKind::OpenaiApiKey
            | UpstreamKind::GeminiApiKey
            | UpstreamKind::XaiApiKey
            | UpstreamKind::MuseApiKey => {
                (upstream.credential_mode == CredentialMode::Wif
                    || upstream.api_key_ciphertext.is_some())
                    && !view.api_key_stops.is_blocked(upstream)
            }
        }
}

fn same_binding(before: &UpstreamRecord, live: &UpstreamRecord) -> bool {
    before.id == live.id
        && before.revision == live.revision
        && before.owner_epoch == live.owner_epoch
        && before.oauth_token_generation == live.oauth_token_generation
}

fn valid_catalog_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
}

/// `/v1/models` lists the ids of the public API. The Muse Code listing covers
/// subscription models and describes their modalities.
const MUSE_CATALOG_PATHS: [&str; 2] = ["/v1/models", "/muse-code/models"];

/// Meta serves the subscription catalog to the exchanged key, never to the
/// OAuth token.
fn muse_oauth_catalog_request(
    base: &Url,
    path: &str,
    bundle: &OAuthTokenBundle,
) -> Option<Request<Full<Bytes>>> {
    bundle.muse.as_ref()?;
    let mut bearer =
        HeaderValue::from_str(&format!("Bearer {}", bundle.inference_secret())).ok()?;
    bearer.set_sensitive(true);
    let mut url = upstream_request_url(base, path, None);
    url.set_fragment(None);
    Request::builder()
        .method(Method::GET)
        .uri(url.as_str())
        .header(ACCEPT, "application/json")
        .header(AUTHORIZATION, bearer)
        .body(Full::new(Bytes::new()))
        .ok()
}

/// Adds the client metadata to the public rows and appends rows that only the
/// client listing has. Either listing alone is still evidence.
fn merge_muse_catalogs(models: Option<Value>, client: Option<Value>) -> Option<Value> {
    let (mut models, mut client) = match (models, client) {
        (Some(models), Some(client)) => (models, client),
        (models, client) => return models.or(client),
    };
    let Some(client_rows) = client.get_mut("data").and_then(Value::as_array_mut) else {
        return Some(models);
    };
    let Some(rows) = models.get_mut("data").and_then(Value::as_array_mut) else {
        return Some(client);
    };
    for client_row in client_rows.drain(..) {
        match rows.iter_mut().find(|row| row["id"] == client_row["id"]) {
            Some(row) => {
                if let Some(row) = row.as_object_mut()
                    && let Value::Object(mut client_row) = client_row
                    && let Some(metadata) = client_row.remove("metadata")
                {
                    row.insert("metadata".to_owned(), metadata);
                }
            }
            None => rows.push(client_row),
        }
    }
    Some(models)
}

fn oauth_catalog_request(
    config: &Config,
    upstream: &UpstreamRecord,
    base: Option<&Url>,
    bundle: &OAuthTokenBundle,
    query: Option<&str>,
) -> Option<Request<Full<Bytes>>> {
    let mut request = Request::builder().header(ACCEPT, "application/json");
    let (mut url, body) = match upstream.kind {
        UpstreamKind::AnthropicOauth => {
            request = request
                .method(Method::GET)
                .header("anthropic-version", "2023-06-01")
                .header("anthropic-beta", "oauth-2025-04-20");
            (
                upstream_request_url(base?, "/v1/models", query),
                Bytes::new(),
            )
        }
        UpstreamKind::XaiOauth => {
            request = request
                .method(Method::GET)
                .header(
                    "x-grok-client-version",
                    cc_lb_oauth_protocol::XAI_GROK_CLIENT_VERSION,
                )
                .header("x-xai-token-auth", "xai-grok-cli");
            (
                upstream_request_url(base?, "/v1/models", query),
                Bytes::new(),
            )
        }
        UpstreamKind::GeminiOauth => {
            let (profile, default) = match bundle.oauth_profile {
                GeminiOAuthProfile::GeminiCli => (
                    GeminiOAuthProfile::GeminiCli,
                    config.oauth.gemini.as_ref().map(|cfg| &cfg.code_assist_url),
                ),
                GeminiOAuthProfile::Antigravity => {
                    let antigravity = config.oauth.antigravity.as_ref();
                    request = request.header(
                        USER_AGENT,
                        antigravity
                            .map_or(cc_lb_oauth_protocol::ANTIGRAVITY_OAUTH_USER_AGENT, |cfg| {
                                cfg.user_agent.as_str()
                            }),
                    );
                    (
                        GeminiOAuthProfile::Antigravity,
                        antigravity.map(|cfg| &cfg.code_assist_url),
                    )
                }
            };
            request = request
                .method(Method::POST)
                .header(CONTENT_TYPE, "application/json");
            let url = resolve_gemini_oauth_target(
                profile,
                upstream.base_url.as_ref(),
                None,
                default,
                GeminiOAuthOperation::FetchAvailableModels,
            )
            .ok()?
            .into_endpoint();
            let body =
                serde_json::to_vec(&serde_json::json!({"project": bundle.project_id})).ok()?;
            (url, Bytes::from(body))
        }
        _ => return None,
    };
    if !valid_catalog_url(&url) {
        return None;
    }
    url.set_fragment(None);
    let mut bearer = HeaderValue::from_str(&format!("Bearer {}", bundle.access_token)).ok()?;
    bearer.set_sensitive(true);
    request
        .header(AUTHORIZATION, bearer)
        .uri(url.as_str())
        .body(Full::new(body))
        .ok()
}

struct CatalogGet {
    url: Url,
    upstream_id: Uuid,
    anthropic: bool,
}

impl UpstreamDialect for CatalogGet {
    fn shape(
        &self,
        _context: &DialectShapeContext,
        _upstream: &Upstream,
        _principal: &Principal,
        builder: &mut ShapedRequestBuilder,
    ) -> Result<ShapedRequest, DialectError> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        if self.anthropic {
            headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        }
        let mut shaped =
            builder.shaped_request(self.url.clone(), Method::GET, headers, Bytes::new());
        shaped.set_upstream_id(self.upstream_id);
        Ok(shaped)
    }
}

async fn signed_catalog_get(
    signer: &dyn cc_lb_upstream::Signer,
    direct: &Upstream,
    upstream: &UpstreamRecord,
    base: &Url,
    path: &str,
    query: Option<&str>,
    allowed: impl Fn() -> bool + Send,
) -> Option<Request<Full<Bytes>>> {
    if !allowed() {
        return None;
    }
    let mut url = upstream_request_url(base, path, query);
    url.set_fragment(None);
    // The Vertex signer translates the public path to its location's resource.
    let expected = match (upstream.kind, upstream.vertex.as_ref()) {
        (UpstreamKind::VertexCredential, Some(config)) => cc_lb_vertex_rewrite::build_url(
            config,
            upstream.base_url.as_ref(),
            cc_lb_vertex_rewrite::VertexRoute::Models,
            None,
            query.unwrap_or_default(),
        )
        .ok()?,
        _ => url.clone(),
    };
    let dialect = CatalogGet {
        url,
        upstream_id: upstream.id,
        anthropic: upstream.kind == UpstreamKind::AnthropicApiKey,
    };
    let shaped = shape_request(
        &dialect,
        &DialectShapeContext {
            request_id: String::new(),
            downstream_headers: HeaderMap::new(),
            method: Method::GET,
            path: path.to_owned(),
            query: query.map(str::to_owned),
            body_bytes: Bytes::new(),
        },
        direct,
        &Principal {
            id: String::new(),
            kind: PrincipalKind::InternalKey,
        },
    )
    .ok()?;
    let (url, method, headers, body) = sign_request(signer, shaped).await.ok()?.into_parts();
    // A catalog probe must never become an inference request or change origin.
    if !allowed() || url != expected || method != Method::GET || !body.is_empty() {
        return None;
    }
    let mut request = Request::builder()
        .method(method)
        .uri(url.as_str())
        .body(Full::new(body))
        .ok()?;
    *request.headers_mut() = headers;
    Some(request)
}

#[cfg(test)]
mod tests;
