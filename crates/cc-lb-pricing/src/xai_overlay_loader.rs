use std::sync::Arc;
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
pub const XAI_OVERLAY_HTTP_TIMEOUT: Duration = Duration::from_secs(10);

type HttpClient = Client<hyper_rustls::HttpsConnector<HttpConnector>, Empty<Bytes>>;

#[derive(Clone)]
pub struct XaiOverlaySource {
    pub upstream_id: Uuid,
    pub origin: String,
    api_key: Zeroizing<String>,
}

impl std::fmt::Debug for XaiOverlaySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XaiOverlaySource")
            .field("upstream_id", &self.upstream_id)
            .field("origin", &self.origin)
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
            api_key: Zeroizing::new(api_key.to_owned()),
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

fn build_http_client() -> HttpClient {
    let connector = HttpsConnectorBuilder::new()
        .with_webpki_roots()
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
        }
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    /// Resolves trusted `XaiApiKey` upstreams and fetches `/v1/language-models` +
    /// `/v1/image-generation-models`. Returns `Ok(None)` cleanly when zero eligible
    /// `XaiApiKey` upstreams exist (e.g. OAuth-only deployments).
    pub async fn fetch_and_fingerprint_from_upstreams(
        &self,
        upstreams: &[UpstreamRecord],
        aead: &AeadService,
    ) -> Result<Option<FetchedCatalog>, LoaderError> {
        let selected = select_trusted_xai_api_key_upstreams(upstreams, aead);
        if selected.sources.is_empty() {
            if selected.trusted_upstreams_seen > 0 && selected.key_resolution_failures > 0 {
                return Err(LoaderError::Validation(
                    "all trusted xAI API-key upstreams failed credential resolution".to_owned(),
                ));
            }
            return Ok(None);
        }
        self.fetch_and_fingerprint_from_sources(&selected.sources)
            .await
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
        let lm_url = format!("{}/v1/language-models", source.origin);
        let lm_bytes = self
            .fetch_json_bytes(&lm_url, source.api_key.as_str())
            .await?;

        let img_url = format!("{}/v1/image-generation-models", source.origin);
        let img_bytes = match self
            .fetch_json_bytes(&img_url, source.api_key.as_str())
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
        api_key: &str,
    ) -> Result<Vec<u8>, SourceFetchError> {
        let auth_header = format!("Bearer {api_key}");
        let request = Request::get(url)
            .header(http::header::AUTHORIZATION, auth_header)
            .header(http::header::ACCEPT, "application/json")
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
    Other(LoaderError),
}

#[cfg(test)]
mod tests {
    use super::*;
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
