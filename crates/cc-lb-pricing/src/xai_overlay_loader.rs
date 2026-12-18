use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use cc_lb_aead::AeadService;
use cc_lb_clock::ClockHandle;
use cc_lb_control::anthropic_api_key::resolve_api_key;
use cc_lb_storage_api::{
    PriceCatalogCache, PriceCatalogSnapshotFetch, StorageError, UpstreamKind, UpstreamRecord,
};
use http::{Request, StatusCode};
use http_body_util::{BodyExt, Empty};
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::PriceCatalog;
use crate::loader::{FetchedCatalog, LoaderError};
use crate::xai_catalog_parser::{
    MAX_XAI_OVERLAY_PAYLOAD_BYTES, XAI_PRICE_CATALOG_SOURCE, build_xai_overlay_envelope_bytes,
    parse_xai_catalog_overlay_json,
};

pub const DEFAULT_XAI_API_ORIGIN: &str = "https://api.x.ai";
pub const XAI_OAUTH_CLIENT_VERSION: &str = "1.0.100";
pub const MAX_XAI_OAUTH_OVERLAY_SOURCES_PER_TICK: usize = 3;
pub const XAI_OVERLAY_HTTP_TIMEOUT: Duration = Duration::from_secs(10);

type HttpClient = Client<hyper_rustls::HttpsConnector<HttpConnector>, Empty<Bytes>>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum XaiOverlayAuthKind {
    #[default]
    ApiKey,
    Oauth,
}

#[derive(Clone)]
pub struct XaiOverlaySource {
    pub upstream_id: Uuid,
    pub origin: String,
    pub auth_kind: XaiOverlayAuthKind,
    api_key: Zeroizing<String>,
}

impl std::fmt::Debug for XaiOverlaySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XaiOverlaySource")
            .field("upstream_id", &self.upstream_id)
            .field("origin", &self.origin)
            .field("auth_kind", &self.auth_kind)
            .field("api_key", &"<redacted>")
            .finish()
    }
}

impl XaiOverlaySource {
    #[cfg(test)]
    pub(crate) fn for_test(upstream_id: Uuid, origin: impl Into<String>, api_key: &str) -> Self {
        Self {
            upstream_id,
            origin: origin.into().trim_end_matches('/').to_owned(),
            auth_kind: XaiOverlayAuthKind::ApiKey,
            api_key: Zeroizing::new(api_key.to_owned()),
        }
    }

    #[cfg(test)]
    pub(crate) fn for_oauth_test(
        upstream_id: Uuid,
        origin: impl Into<String>,
        access_token: &str,
    ) -> Self {
        Self {
            upstream_id,
            origin: origin.into().trim_end_matches('/').to_owned(),
            auth_kind: XaiOverlayAuthKind::Oauth,
            api_key: Zeroizing::new(access_token.to_owned()),
        }
    }
}

/// Validates that `url` targets a trusted canonical xAI API host over HTTPS.
///
/// Accepts only `https://api.x.ai` and verified `https://*.api.x.ai` hosts
/// with no embedded credentials. Rejects third-party gateways and
/// `cli-chat-proxy.grok.com`.
pub fn is_trusted_xai_catalog_base_url(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if host == "api.x.ai" {
        return true;
    }
    host.strip_suffix(".api.x.ai")
        .is_some_and(|sub| !sub.is_empty() && !sub.starts_with('.') && !sub.ends_with('.'))
}

fn is_trusted_xai_grok_cli_base_url(url: &Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    url.host_str()
        .map(|host| host.trim_end_matches('.').to_ascii_lowercase())
        .as_deref()
        == Some("cli-chat-proxy.grok.com")
}

#[derive(Debug, Default)]
pub struct SelectedXaiOverlaySources {
    pub sources: Vec<XaiOverlaySource>,
    pub trusted_upstreams_seen: usize,
    pub key_resolution_failures: usize,
}

/// Selects enabled `UpstreamKind::XaiApiKey` upstreams whose `base_url` is a
/// trusted canonical xAI host (`api.x.ai` or `*.api.x.ai` over `https`).
///
/// OAuth upstreams (`XaiOauth`) and untrusted custom gateways (including
/// `cli-chat-proxy.grok.com`) are excluded without touching inference state.
pub fn select_trusted_xai_api_key_upstreams(
    upstreams: &[UpstreamRecord],
    aead: &AeadService,
) -> SelectedXaiOverlaySources {
    let mut selected = SelectedXaiOverlaySources::default();
    for upstream in upstreams {
        if !upstream.enabled || upstream.kind != UpstreamKind::XaiApiKey {
            continue;
        }
        let origin = match upstream.base_url.as_ref() {
            None => DEFAULT_XAI_API_ORIGIN.to_owned(),
            Some(url) => {
                if !is_trusted_xai_catalog_base_url(url) {
                    tracing::warn!(
                        upstream_id = %upstream.id,
                        host = url.host_str().unwrap_or("<missing>"),
                        scheme = url.scheme(),
                        "skipping untrusted xAI upstream base_url for catalog overlay fetch"
                    );
                    continue;
                }
                url.origin().ascii_serialization()
            }
        };
        selected.trusted_upstreams_seen = selected.trusted_upstreams_seen.saturating_add(1);
        match resolve_api_key(aead, upstream) {
            Ok(api_key) => selected.sources.push(XaiOverlaySource {
                upstream_id: upstream.id,
                origin,
                auth_kind: XaiOverlayAuthKind::ApiKey,
                api_key,
            }),
            Err(reason) => {
                selected.key_resolution_failures =
                    selected.key_resolution_failures.saturating_add(1);
                tracing::warn!(
                    upstream_id = %upstream.id,
                    ?reason,
                    "failed to resolve xAI API key for catalog overlay fetch"
                );
            }
        }
    }
    selected
}

/// Selects enabled `UpstreamKind::XaiOauth` upstreams whose stored credentials
/// are not marked `refresh_requires_reconnect` and decrypt cleanly.
///
/// Security pinning: `base_url = None` or `https://cli-chat-proxy.grok.com`
/// is pinned to `https://api.x.ai`. Custom `base_url`s are accepted only when
/// [`is_trusted_xai_catalog_base_url`] returns `true`. At most
/// [`MAX_XAI_OAUTH_OVERLAY_SOURCES_PER_TICK`] decrypted sources are returned.
pub fn select_trusted_xai_oauth_overlay_sources(
    upstreams: &[UpstreamRecord],
    aead: &AeadService,
) -> SelectedXaiOverlaySources {
    select_trusted_xai_oauth_overlay_sources_from(upstreams, aead, 0)
}

fn select_trusted_xai_oauth_overlay_sources_from(
    upstreams: &[UpstreamRecord],
    aead: &AeadService,
    rotation_offset: usize,
) -> SelectedXaiOverlaySources {
    let mut selected = SelectedXaiOverlaySources::default();
    let mut eligible: Vec<(&UpstreamRecord, String)> = Vec::new();
    for upstream in upstreams {
        if !upstream.enabled || upstream.kind != UpstreamKind::XaiOauth {
            continue;
        }
        if cc_lb_storage_api::credential_failure_is_terminal(
            upstream.kind,
            upstream.last_apply_error.as_deref(),
        ) {
            continue;
        }
        let origin = match upstream.base_url.as_ref() {
            None => DEFAULT_XAI_API_ORIGIN.to_owned(),
            Some(url) if is_trusted_xai_grok_cli_base_url(url) => DEFAULT_XAI_API_ORIGIN.to_owned(),
            Some(url) if is_trusted_xai_catalog_base_url(url) => url.origin().ascii_serialization(),
            Some(url) => {
                tracing::warn!(
                    upstream_id = %upstream.id,
                    host = url.host_str().unwrap_or("<missing>"),
                    scheme = url.scheme(),
                    "skipping untrusted xAI OAuth upstream base_url for catalog overlay fetch"
                );
                continue;
            }
        };
        selected.trusted_upstreams_seen = selected.trusted_upstreams_seen.saturating_add(1);
        eligible.push((upstream, origin));
    }
    if eligible.is_empty() {
        return selected;
    }
    let start = rotation_offset % eligible.len();
    for (upstream, origin) in eligible
        .iter()
        .skip(start)
        .chain(eligible.iter().take(start))
    {
        let Some(credentials) = upstream.oauth_credentials.as_ref() else {
            selected.key_resolution_failures = selected.key_resolution_failures.saturating_add(1);
            tracing::warn!(
                upstream_id = %upstream.id,
                "missing xAI OAuth credentials for catalog overlay fetch"
            );
            continue;
        };
        match credentials.decrypt(aead, upstream.id.as_bytes()) {
            Ok(bundle) => {
                if bundle.access_token.trim().is_empty() {
                    selected.key_resolution_failures =
                        selected.key_resolution_failures.saturating_add(1);
                    tracing::warn!(
                        upstream_id = %upstream.id,
                        "xAI OAuth access_token is empty for catalog overlay fetch"
                    );
                    continue;
                }
                selected.sources.push(XaiOverlaySource {
                    upstream_id: upstream.id,
                    origin: origin.clone(),
                    auth_kind: XaiOverlayAuthKind::Oauth,
                    api_key: Zeroizing::new(bundle.access_token),
                });
                if selected.sources.len() >= MAX_XAI_OAUTH_OVERLAY_SOURCES_PER_TICK {
                    break;
                }
            }
            Err(error) => {
                selected.key_resolution_failures =
                    selected.key_resolution_failures.saturating_add(1);
                tracing::warn!(
                    upstream_id = %upstream.id,
                    %error,
                    "failed to decrypt xAI OAuth credentials for catalog overlay fetch"
                );
            }
        }
    }
    selected
}

fn build_http_client() -> HttpClient {
    let connector = HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
        .expect("the aws-lc-rs provider supports rustls' default protocol versions")
        .https_or_http()
        .enable_http1()
        .enable_http2()
        .build();
    Client::builder(TokioExecutor::new()).build(connector)
}

pub struct XaiOverlayLoader {
    catalog: Arc<PriceCatalog>,
    storage: Arc<dyn PriceCatalogCache>,
    http: HttpClient,
    clock: ClockHandle,
    source: String,
    oauth_rotation_cursor: AtomicUsize,
    #[cfg(test)]
    test_origin_override: Option<String>,
}

impl XaiOverlayLoader {
    pub fn new(
        catalog: Arc<PriceCatalog>,
        storage: Arc<dyn PriceCatalogCache>,
        clock: ClockHandle,
    ) -> Self {
        Self {
            catalog,
            storage,
            http: build_http_client(),
            clock,
            source: XAI_PRICE_CATALOG_SOURCE.to_owned(),
            oauth_rotation_cursor: AtomicUsize::new(0),
            #[cfg(test)]
            test_origin_override: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_test_origin_override(mut self, origin: impl Into<String>) -> Self {
        self.test_origin_override = Some(origin.into().trim_end_matches('/').to_owned());
        self
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// Resolves trusted `XaiApiKey` upstreams (Tier 1) first and falls back to
    /// trusted `XaiOauth` upstreams (Tier 2) when Tier 1 is empty or fails,
    /// fetching `/v1/language-models` + `/v1/image-generation-models`.
    ///
    /// Never marks OAuth credentials as reconnect-required or disables
    /// inference on `401`/`403`. When Tier 1 is empty and all Tier 2 OAuth
    /// attempts fail with non-retriable `401`/`403`/`429`, logs a warning and
    /// returns `Ok(None)` so the scheduler does not enter a 30s retry storm.
    pub async fn fetch_and_fingerprint_from_upstreams(
        &self,
        upstreams: &[UpstreamRecord],
        aead: &AeadService,
    ) -> Result<Option<FetchedCatalog>, LoaderError> {
        let tier1 = select_trusted_xai_api_key_upstreams(upstreams, aead);
        if !tier1.sources.is_empty() {
            match self
                .fetch_and_fingerprint_from_sources(&tier1.sources)
                .await
            {
                Ok(Some(fetched)) => return Ok(Some(fetched)),
                Ok(None) => {}
                Err(tier1_err) => {
                    let oauth_offset = self
                        .oauth_rotation_cursor
                        .fetch_add(MAX_XAI_OAUTH_OVERLAY_SOURCES_PER_TICK, Ordering::Relaxed);
                    let tier2 = select_trusted_xai_oauth_overlay_sources_from(
                        upstreams,
                        aead,
                        oauth_offset,
                    );
                    if !tier2.sources.is_empty()
                        && let Ok(Some(fetched)) = self
                            .fetch_and_fingerprint_from_sources(&tier2.sources)
                            .await
                    {
                        return Ok(Some(fetched));
                    }
                    return Err(tier1_err);
                }
            }
        }

        let oauth_offset = self
            .oauth_rotation_cursor
            .fetch_add(MAX_XAI_OAUTH_OVERLAY_SOURCES_PER_TICK, Ordering::Relaxed);
        let tier2 = select_trusted_xai_oauth_overlay_sources_from(upstreams, aead, oauth_offset);
        if tier2.sources.is_empty() {
            if tier1.trusted_upstreams_seen > 0 && tier1.key_resolution_failures > 0 {
                return Err(LoaderError::Validation(
                    "all trusted xAI API-key upstreams failed credential resolution".to_owned(),
                ));
            }
            return Ok(None);
        }
        self.fetch_and_fingerprint_from_tiered_sources(&[], &tier2.sources)
            .await
    }

    /// Tries Tier 1 sources first and falls back to Tier 2 OAuth sources when
    /// Tier 1 is empty or all Tier 1 sources fail.
    pub async fn fetch_and_fingerprint_from_tiered_sources(
        &self,
        tier1: &[XaiOverlaySource],
        tier2: &[XaiOverlaySource],
    ) -> Result<Option<FetchedCatalog>, LoaderError> {
        if !tier1.is_empty() {
            match self.fetch_and_fingerprint_from_sources(tier1).await {
                Ok(Some(fetched)) => return Ok(Some(fetched)),
                Ok(None) => {}
                Err(tier1_err) => {
                    if !tier2.is_empty()
                        && let Ok(Some(fetched)) =
                            self.fetch_and_fingerprint_from_sources(tier2).await
                    {
                        return Ok(Some(fetched));
                    }
                    return Err(tier1_err);
                }
            }
        }
        self.fetch_and_fingerprint_from_oauth_fallback(tier2).await
    }

    async fn fetch_and_fingerprint_from_oauth_fallback(
        &self,
        sources: &[XaiOverlaySource],
    ) -> Result<Option<FetchedCatalog>, LoaderError> {
        if sources.is_empty() {
            return Ok(None);
        }

        let mut all_non_retriable_status = true;
        let mut last_status: Option<u16> = None;
        let mut last_error: Option<LoaderError> = None;
        for source in sources {
            match self.fetch_from_single_source(source).await {
                Ok(fetched) => return Ok(Some(fetched)),
                Err(SourceFetchError::AuthRejected(status)) => {
                    tracing::warn!(
                        upstream_id = %source.upstream_id,
                        %status,
                        "xAI OAuth catalog overlay fetch rejected credential; rotating to next upstream without disabling credential or marking reconnect_required"
                    );
                    last_status = Some(status.as_u16());
                    last_error = Some(LoaderError::Http(format!("unexpected status {status}")));
                }
                Err(SourceFetchError::RateLimited(status)) => {
                    tracing::warn!(
                        upstream_id = %source.upstream_id,
                        %status,
                        "xAI OAuth catalog overlay fetch rate-limited; rotating to next upstream"
                    );
                    last_status = Some(status.as_u16());
                    last_error = Some(LoaderError::Http(format!("unexpected status {status}")));
                }
                Err(SourceFetchError::Other(err)) => {
                    all_non_retriable_status = false;
                    tracing::warn!(
                        upstream_id = %source.upstream_id,
                        error = %err,
                        "xAI OAuth catalog overlay fetch failed; trying next eligible upstream"
                    );
                    last_error = Some(err);
                }
            }
        }

        if all_non_retriable_status {
            tracing::warn!(
                attempts = sources.len(),
                last_status = ?last_status,
                "all xAI OAuth catalog overlay fallback attempts returned non-retriable 401/403/429; skipping overlay update until next scheduled refresh"
            );
            return Ok(None);
        }

        Err(last_error.unwrap_or_else(|| {
            LoaderError::Http("no eligible xAI OAuth upstream succeeded".to_owned())
        }))
    }

    pub async fn fetch_and_fingerprint_from_sources(
        &self,
        sources: &[XaiOverlaySource],
    ) -> Result<Option<FetchedCatalog>, LoaderError> {
        if sources.is_empty() {
            return Ok(None);
        }

        let mut last_error: Option<LoaderError> = None;
        for source in sources {
            match self.fetch_from_single_source(source).await {
                Ok(fetched) => return Ok(Some(fetched)),
                Err(SourceFetchError::AuthRejected(status)) => {
                    tracing::warn!(
                        upstream_id = %source.upstream_id,
                        %status,
                        "xAI catalog overlay fetch rejected credential; rotating to next upstream without disabling credential"
                    );
                    last_error = Some(LoaderError::Http(format!("unexpected status {status}")));
                }
                Err(SourceFetchError::RateLimited(status)) => {
                    tracing::warn!(
                        upstream_id = %source.upstream_id,
                        %status,
                        "xAI catalog overlay fetch rate-limited; rotating to next upstream"
                    );
                    last_error = Some(LoaderError::Http(format!("unexpected status {status}")));
                }
                Err(SourceFetchError::Other(err)) => {
                    tracing::warn!(
                        upstream_id = %source.upstream_id,
                        error = %err,
                        "xAI catalog overlay fetch failed; trying next eligible upstream"
                    );
                    last_error = Some(err);
                }
            }
        }

        Err(last_error.unwrap_or_else(|| {
            LoaderError::Http("no eligible xAI API-key upstream succeeded".to_owned())
        }))
    }

    async fn fetch_from_single_source(
        &self,
        source: &XaiOverlaySource,
    ) -> Result<FetchedCatalog, SourceFetchError> {
        #[cfg(test)]
        let origin = self
            .test_origin_override
            .as_deref()
            .unwrap_or(&source.origin);
        #[cfg(not(test))]
        let origin = &source.origin;

        let lm_url = format!("{origin}/v1/language-models");
        let lm_bytes = self
            .fetch_json_bytes(&lm_url, source.auth_kind, source.api_key.as_str())
            .await?;

        let img_url = format!("{origin}/v1/image-generation-models");
        let img_bytes = match self
            .fetch_json_bytes(&img_url, source.auth_kind, source.api_key.as_str())
            .await
        {
            Ok(bytes) => Some(bytes),
            Err(SourceFetchError::Other(LoaderError::Http(msg)))
                if msg.contains("404") || msg.contains("405") || msg.contains("501") =>
            {
                None
            }
            Err(err) => return Err(err),
        };

        let envelope_bytes = build_xai_overlay_envelope_bytes(&lm_bytes, img_bytes.as_deref())
            .map_err(SourceFetchError::Other)?;
        let overlay = parse_xai_catalog_overlay_json(&envelope_bytes, &*self.clock)
            .map_err(SourceFetchError::Other)?;
        Ok(FetchedCatalog {
            fetched_at_ms: overlay.fetched_at_ms,
            fingerprint: overlay.payload_hash,
            bytes: envelope_bytes,
        })
    }

    async fn fetch_json_bytes(
        &self,
        url: &str,
        auth_kind: XaiOverlayAuthKind,
        token: &str,
    ) -> Result<Vec<u8>, SourceFetchError> {
        let auth_header = format!("Bearer {token}");
        let mut builder = Request::get(url)
            .header(http::header::AUTHORIZATION, auth_header)
            .header(http::header::ACCEPT, "application/json");
        if auth_kind == XaiOverlayAuthKind::Oauth {
            builder = builder.header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION);
        }
        let request = builder
            .body(Empty::<Bytes>::new())
            .map_err(|error| SourceFetchError::Other(LoaderError::Http(error.to_string())))?;

        let response = tokio::time::timeout(XAI_OVERLAY_HTTP_TIMEOUT, self.http.request(request))
            .await
            .map_err(|_| {
                SourceFetchError::Other(LoaderError::Http("request timed out".to_owned()))
            })?
            .map_err(|error| SourceFetchError::Other(LoaderError::Http(error.to_string())))?;

        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(SourceFetchError::AuthRejected(status));
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(SourceFetchError::RateLimited(status));
        }
        if !status.is_success() {
            return Err(SourceFetchError::Other(LoaderError::Http(format!(
                "unexpected status {status}"
            ))));
        }

        let mut body = response.into_body();
        let mut bytes = Vec::new();
        tokio::time::timeout(XAI_OVERLAY_HTTP_TIMEOUT, async {
            while let Some(frame_result) = body.frame().await {
                let frame = frame_result.map_err(|error| {
                    SourceFetchError::Other(LoaderError::Http(error.to_string()))
                })?;
                if let Some(chunk) = frame.data_ref() {
                    if bytes.len().saturating_add(chunk.len()) > MAX_XAI_OVERLAY_PAYLOAD_BYTES {
                        return Err(SourceFetchError::Other(LoaderError::Validation(format!(
                            "xAI catalog overlay response exceeded {MAX_XAI_OVERLAY_PAYLOAD_BYTES} byte cap"
                        ))));
                    }
                    bytes.extend_from_slice(chunk);
                }
            }
            Ok(bytes)
        })
        .await
        .map_err(|_| {
            SourceFetchError::Other(LoaderError::Http("response body timed out".to_owned()))
        })?
    }

    pub async fn persist_overlay(&self, fetched: &FetchedCatalog) -> Result<(), LoaderError> {
        self.storage
            .put_price_overlay(&self.source, &fetched.bytes, fetched.fetched_at_ms)
            .await
            .map_err(|error| LoaderError::Storage(error.to_string()))
    }

    pub async fn install_latest_local(&self) -> Result<bool, LoaderError> {
        let current_hash = self.catalog.overlay_payload_hash();
        match self
            .storage
            .get_price_overlay_if_changed(&self.source, &current_hash)
            .await
        {
            Ok(PriceCatalogSnapshotFetch::Changed(record)) => {
                let mut overlay = parse_xai_catalog_overlay_json(&record.json_bytes, &*self.clock)?;
                overlay.fetched_at_ms = record.fetched_at_ms;
                self.catalog.install_xai_overlay(overlay);
                Ok(true)
            }
            Ok(PriceCatalogSnapshotFetch::Unchanged(_))
            | Ok(PriceCatalogSnapshotFetch::Missing) => Ok(false),
            Err(error @ StorageError::Corrupted { .. }) => {
                Err(LoaderError::Storage(error.to_string()))
            }
            Err(error) => Err(LoaderError::Storage(error.to_string())),
        }
    }
}

enum SourceFetchError {
    AuthRejected(StatusCode),
    RateLimited(StatusCode),
    Other(LoaderError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_lb_aead::EncryptedOAuthTokens;
    use cc_lb_storage_api::MetaStore;
    use cc_lb_storage_sqlite::SqliteStorage;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn make_upstream(
        aead: &AeadService,
        kind: UpstreamKind,
        enabled: bool,
        base_url: Option<&str>,
        api_key: Option<&str>,
    ) -> UpstreamRecord {
        let id = Uuid::new_v4();
        UpstreamRecord {
            id,
            name: format!("up-{id}"),
            kind,
            base_url: base_url.map(|u| Url::parse(u).expect("valid url")),
            api_key_ciphertext: api_key.map(|key| {
                aead.encrypt(key.as_bytes(), id.as_bytes())
                    .expect("encrypt")
            }),
            enabled,
            ..UpstreamRecord::default()
        }
    }

    fn make_oauth_upstream(
        aead: &AeadService,
        enabled: bool,
        base_url: Option<&str>,
        access_token: Option<&str>,
        last_apply_error: Option<&str>,
    ) -> UpstreamRecord {
        let id = Uuid::new_v4();
        let oauth_credentials = access_token.map(|token| {
            let payload = serde_json::json!({
                "access_token": token,
                "refresh_token": "xai-refresh-unused",
                "expires_at_unix_secs": 2_000_000_000_u64,
                "scopes": [],
            });
            let ciphertext = aead
                .encrypt(
                    &serde_json::to_vec(&payload).expect("serialize oauth bundle"),
                    id.as_bytes(),
                )
                .expect("encrypt oauth bundle");
            EncryptedOAuthTokens::from_ciphertext(ciphertext)
        });
        UpstreamRecord {
            id,
            name: format!("oauth-{id}"),
            kind: UpstreamKind::XaiOauth,
            base_url: base_url.map(|u| Url::parse(u).expect("valid url")),
            oauth_credentials,
            last_apply_error: last_apply_error.map(str::to_owned),
            enabled,
            ..UpstreamRecord::default()
        }
    }

    #[test]
    fn trusted_host_validation_enforces_f4_rules() {
        for trusted in [
            "https://api.x.ai/",
            "https://api.x.ai/v1",
            "https://us-east-1.api.x.ai/",
            "https://API.X.AI.",
        ] {
            let url = Url::parse(trusted).unwrap();
            assert!(
                is_trusted_xai_catalog_base_url(&url),
                "expected trusted: {trusted}"
            );
        }
        for untrusted in [
            "http://api.x.ai/",
            "https://cli-chat-proxy.grok.com/",
            "https://evil.com/",
            "https://api.x.ai.evil.com/",
            "https://notapi.x.ai/",
            "https://user:pass@api.x.ai/",
            "https://.api.x.ai/",
        ] {
            let url = Url::parse(untrusted).unwrap();
            assert!(
                !is_trusted_xai_catalog_base_url(&url),
                "expected untrusted: {untrusted}"
            );
        }
    }

    #[test]
    fn upstream_selection_excludes_oauth_disabled_and_untrusted_hosts() {
        let aead = AeadService::from_master_key([7; 32]);
        let oauth = make_upstream(&aead, UpstreamKind::XaiOauth, true, None, None);
        let disabled = make_upstream(
            &aead,
            UpstreamKind::XaiApiKey,
            false,
            None,
            Some("xai-disabled"),
        );
        let grok_cli = make_upstream(
            &aead,
            UpstreamKind::XaiApiKey,
            true,
            Some("https://cli-chat-proxy.grok.com/"),
            Some("xai-cli-proxy"),
        );
        let third_party = make_upstream(
            &aead,
            UpstreamKind::XaiApiKey,
            true,
            Some("https://gateway.untrusted.example/"),
            Some("xai-third-party"),
        );
        let valid_default = make_upstream(
            &aead,
            UpstreamKind::XaiApiKey,
            true,
            None,
            Some("xai-good-1"),
        );
        let valid_regional = make_upstream(
            &aead,
            UpstreamKind::XaiApiKey,
            true,
            Some("https://us-east-1.api.x.ai/v1"),
            Some("xai-good-2"),
        );

        let oauth_only = select_trusted_xai_api_key_upstreams(std::slice::from_ref(&oauth), &aead);
        assert!(oauth_only.sources.is_empty());
        assert_eq!(oauth_only.trusted_upstreams_seen, 0);

        let selected = select_trusted_xai_api_key_upstreams(
            &[
                oauth,
                disabled,
                grok_cli,
                third_party,
                valid_default.clone(),
                valid_regional.clone(),
            ],
            &aead,
        );
        assert_eq!(selected.sources.len(), 2);
        assert_eq!(selected.sources[0].upstream_id, valid_default.id);
        assert_eq!(selected.sources[0].origin, "https://api.x.ai");
        assert_eq!(selected.sources[1].upstream_id, valid_regional.id);
        assert_eq!(selected.sources[1].origin, "https://us-east-1.api.x.ai");
    }

    #[tokio::test]
    async fn oauth_only_or_untrusted_deployment_is_clean_noop()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let storage = Arc::new(open_sqlite(&dir, "oauth-noop.sqlite").await?);
        let catalog = PriceCatalog::new_empty();
        let loader = XaiOverlayLoader::new(
            catalog,
            storage,
            Arc::new(cc_lb_clock::TestClock::new_at_secs(1_765_000_000)),
        );
        let aead = AeadService::from_master_key([9; 32]);
        let oauth = make_upstream(&aead, UpstreamKind::XaiOauth, true, None, None);
        let untrusted = make_upstream(
            &aead,
            UpstreamKind::XaiApiKey,
            true,
            Some("https://evil.example.com/"),
            Some("xai-secret"),
        );
        let result = loader
            .fetch_and_fingerprint_from_upstreams(&[oauth, untrusted], &aead)
            .await?;
        assert_eq!(result, None);
        Ok(())
    }

    #[tokio::test]
    async fn rotates_on_401_403_persists_overlay_and_installs_locally()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer bad-key"))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer good-key"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"models":[{"id":"grok-4","prompt_text_token_price":30000,"cached_prompt_text_token_price":7500,"completion_text_token_price":150000,"long_context_threshold":200000,"prompt_text_token_price_long_context":60000}]}"#,
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/image-generation-models"))
            .and(header("authorization", "Bearer good-key"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"models":[{"id":"grok-imagine-image","image_price":200000000}]}"#,
            ))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir()?;
        let storage = Arc::new(open_sqlite(&dir, "rotate.sqlite").await?);
        let catalog = PriceCatalog::new_empty();
        let loader = XaiOverlayLoader::new(
            catalog.clone(),
            storage,
            Arc::new(cc_lb_clock::TestClock::new_at_secs(1_765_000_000)),
        );

        let sources = vec![
            XaiOverlaySource::for_test(Uuid::new_v4(), server.uri(), "bad-key"),
            XaiOverlaySource::for_test(Uuid::new_v4(), server.uri(), "good-key"),
        ];
        let fetched = loader
            .fetch_and_fingerprint_from_sources(&sources)
            .await?
            .expect("rotated source succeeds");
        loader.persist_overlay(&fetched).await?;
        assert!(loader.install_latest_local().await?);
        // Second poll with identical overlay hash is a no-op.
        assert!(!loader.install_latest_local().await?);
        assert_eq!(
            catalog
                .current()
                .models
                .get("xai/grok-4")
                .expect("grok-4")
                .input_per_million_usd
                .as_micros_usd(),
            3_000_000
        );
        assert_eq!(
            catalog
                .current()
                .models
                .get("xai/grok-imagine-image")
                .expect("image model")
                .image_price_micros_usd,
            Some(20_000)
        );
        server.verify().await;
        Ok(())
    }

    #[test]
    fn oauth_selection_enforces_pinning_reconnect_filter_and_per_tick_cap() {
        let aead = AeadService::from_master_key([11; 32]);
        let default_none = make_oauth_upstream(&aead, true, None, Some("tok-default"), None);
        let cli_proxy = make_oauth_upstream(
            &aead,
            true,
            Some("https://cli-chat-proxy.grok.com/"),
            Some("tok-cli-proxy"),
            None,
        );
        let regional = make_oauth_upstream(
            &aead,
            true,
            Some("https://us-east-1.api.x.ai/v1"),
            Some("tok-regional"),
            None,
        );
        let untrusted = make_oauth_upstream(
            &aead,
            true,
            Some("https://evil.example.com/"),
            Some("tok-untrusted"),
            None,
        );
        let cli_http = make_oauth_upstream(
            &aead,
            true,
            Some("http://cli-chat-proxy.grok.com/"),
            Some("tok-http"),
            None,
        );
        let reconnect_required =
            make_oauth_upstream(&aead, true, None, Some("tok-reconnect"), Some("status_401"));
        let disabled = make_oauth_upstream(&aead, false, None, Some("tok-disabled"), None);
        let extra_fourth = make_oauth_upstream(&aead, true, None, Some("tok-fourth"), None);

        let selected = select_trusted_xai_oauth_overlay_sources(
            &[
                reconnect_required,
                disabled,
                untrusted,
                cli_http,
                default_none.clone(),
                cli_proxy.clone(),
                regional.clone(),
                extra_fourth.clone(),
            ],
            &aead,
        );
        assert_eq!(
            selected.sources.len(),
            MAX_XAI_OAUTH_OVERLAY_SOURCES_PER_TICK
        );
        assert_eq!(selected.sources[0].upstream_id, default_none.id);
        assert_eq!(selected.sources[0].origin, "https://api.x.ai");
        assert_eq!(selected.sources[0].auth_kind, XaiOverlayAuthKind::Oauth);
        assert_eq!(selected.sources[1].upstream_id, cli_proxy.id);
        assert_eq!(selected.sources[1].origin, "https://api.x.ai");
        assert_eq!(selected.sources[2].upstream_id, regional.id);
        assert_eq!(selected.sources[2].origin, "https://us-east-1.api.x.ai");

        // Rotating offset ensures a 4th OAuth upstream is visited across ticks.
        let rotated = select_trusted_xai_oauth_overlay_sources_from(
            &[
                default_none,
                cli_proxy,
                regional.clone(),
                extra_fourth.clone(),
            ],
            &aead,
            1,
        );
        assert_eq!(
            rotated.sources.len(),
            MAX_XAI_OAUTH_OVERLAY_SOURCES_PER_TICK
        );
        assert_eq!(rotated.sources[2].upstream_id, extra_fourth.id);
    }

    #[tokio::test]
    async fn api_key_tier_has_priority_over_oauth_tier_and_falls_back_when_tier1_fails()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer api-key-ok"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"models":[{"id":"grok-4","prompt_text_token_price":30000,"cached_prompt_text_token_price":7500,"completion_text_token_price":150000}]}"#,
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/image-generation-models"))
            .and(header("authorization", "Bearer api-key-ok"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer oauth-should-not-run"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir()?;
        let storage = Arc::new(open_sqlite(&dir, "tier-priority.sqlite").await?);
        let catalog = PriceCatalog::new_empty();
        let loader = XaiOverlayLoader::new(
            catalog,
            storage,
            Arc::new(cc_lb_clock::TestClock::new_at_secs(1_765_000_000)),
        );

        let tier1 = vec![XaiOverlaySource::for_test(
            Uuid::new_v4(),
            server.uri(),
            "api-key-ok",
        )];
        let tier2 = vec![XaiOverlaySource::for_oauth_test(
            Uuid::new_v4(),
            server.uri(),
            "oauth-should-not-run",
        )];
        let fetched = loader
            .fetch_and_fingerprint_from_tiered_sources(&tier1, &tier2)
            .await?
            .expect("tier 1 succeeds");
        assert!(!fetched.fingerprint.is_empty());
        server.verify().await;

        // When Tier 1 fails, Tier 2 OAuth succeeds with x-grok-client-version header.
        let fallback_server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer api-key-fail"))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(&fallback_server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer oauth-fallback-ok"))
            .and(header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"models":[{"id":"grok-4","prompt_text_token_price":30000,"cached_prompt_text_token_price":7500,"completion_text_token_price":150000}]}"#,
            ))
            .expect(1)
            .mount(&fallback_server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/image-generation-models"))
            .and(header("authorization", "Bearer oauth-fallback-ok"))
            .and(header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&fallback_server)
            .await;

        let tier1_fail = vec![XaiOverlaySource::for_test(
            Uuid::new_v4(),
            fallback_server.uri(),
            "api-key-fail",
        )];
        let tier2_ok = vec![XaiOverlaySource::for_oauth_test(
            Uuid::new_v4(),
            fallback_server.uri(),
            "oauth-fallback-ok",
        )];
        let fallback_fetched = loader
            .fetch_and_fingerprint_from_tiered_sources(&tier1_fail, &tier2_ok)
            .await?
            .expect("tier 2 fallback succeeds");
        assert!(!fallback_fetched.fingerprint.is_empty());
        fallback_server.verify().await;
        Ok(())
    }

    #[tokio::test]
    async fn oauth_only_non_retriable_401_403_429_returns_ok_none_without_retry_storm()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer oauth-401"))
            .and(header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer oauth-403"))
            .and(header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer oauth-429"))
            .and(header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION))
            .respond_with(ResponseTemplate::new(429))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir()?;
        let storage = Arc::new(open_sqlite(&dir, "oauth-backoff.sqlite").await?);
        let catalog = PriceCatalog::new_empty();
        let loader = XaiOverlayLoader::new(
            catalog,
            storage,
            Arc::new(cc_lb_clock::TestClock::new_at_secs(1_765_000_000)),
        );

        let tier2 = vec![
            XaiOverlaySource::for_oauth_test(Uuid::new_v4(), server.uri(), "oauth-401"),
            XaiOverlaySource::for_oauth_test(Uuid::new_v4(), server.uri(), "oauth-403"),
            XaiOverlaySource::for_oauth_test(Uuid::new_v4(), server.uri(), "oauth-429"),
        ];
        let result = loader
            .fetch_and_fingerprint_from_tiered_sources(&[], &tier2)
            .await?;
        assert_eq!(result, None);
        server.verify().await;

        // Transient 500 still surfaces Err so transient outage retries.
        let transient_server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .respond_with(ResponseTemplate::new(500))
            .expect(1)
            .mount(&transient_server)
            .await;
        let transient_tier2 = vec![XaiOverlaySource::for_oauth_test(
            Uuid::new_v4(),
            transient_server.uri(),
            "oauth-500",
        )];
        let err = loader
            .fetch_and_fingerprint_from_tiered_sources(&[], &transient_tier2)
            .await
            .expect_err("500 must surface retryable LoaderError");
        assert!(matches!(err, LoaderError::Http(_)));
        transient_server.verify().await;
        Ok(())
    }

    #[tokio::test]
    async fn fetch_and_fingerprint_from_upstreams_rotates_oauth_cursor_across_calls()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer oauth-rot-0"))
            .and(header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer oauth-rot-1"))
            .and(header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer oauth-rot-2"))
            .and(header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION))
            .respond_with(ResponseTemplate::new(429))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/language-models"))
            .and(header("authorization", "Bearer oauth-rot-3"))
            .and(header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"{"models":[{"id":"grok-4","prompt_text_token_price":30000,"cached_prompt_text_token_price":7500,"completion_text_token_price":150000}]}"#,
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/image-generation-models"))
            .and(header("authorization", "Bearer oauth-rot-3"))
            .and(header("x-grok-client-version", XAI_OAUTH_CLIENT_VERSION))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir()?;
        let storage = Arc::new(open_sqlite(&dir, "oauth-rotation.sqlite").await?);
        let catalog = PriceCatalog::new_empty();
        let aead = AeadService::from_master_key([11; 32]);
        let upstreams = vec![
            make_oauth_upstream(&aead, true, None, Some("oauth-rot-0"), None),
            make_oauth_upstream(&aead, true, None, Some("oauth-rot-1"), None),
            make_oauth_upstream(&aead, true, None, Some("oauth-rot-2"), None),
            make_oauth_upstream(&aead, true, None, Some("oauth-rot-3"), None),
        ];
        let loader = XaiOverlayLoader::new(
            catalog.clone(),
            storage,
            Arc::new(cc_lb_clock::TestClock::new_at_secs(1_765_000_000)),
        )
        .with_test_origin_override(server.uri());

        // First call tries sources [0, 1, 2]; all return non-retriable 401/403/429 -> Ok(None).
        let first = loader
            .fetch_and_fingerprint_from_upstreams(&upstreams, &aead)
            .await?;
        assert_eq!(first, None);

        // Second call starts at index 3 (4th OAuth upstream), succeeds immediately, and installs.
        let second = loader
            .fetch_and_fingerprint_from_upstreams(&upstreams, &aead)
            .await?
            .expect("second rotated fetch reaches 4th OAuth upstream");
        loader.persist_overlay(&second).await?;
        assert!(loader.install_latest_local().await?);
        assert_eq!(
            catalog.current().models["xai/grok-4"]
                .input_per_million_usd
                .as_micros_usd(),
            3_000_000
        );
        server.verify().await;
        Ok(())
    }

    async fn open_sqlite(
        dir: &tempfile::TempDir,
        file_name: &str,
    ) -> Result<SqliteStorage, Box<dyn std::error::Error>> {
        let database_url = format!("sqlite://{}", dir.path().join(file_name).display());
        let storage = cc_lb_storage_sqlite::open_sqlite(
            &database_url,
            Arc::new(cc_lb_clock::TestClock::new_at_secs(1_765_000_000)),
        )
        .await?;
        storage.initialize().await?;
        Ok(storage)
    }
}
