use std::error::Error as StdError;
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Once};
use std::time::Duration;
#[cfg(not(test))]
use std::time::Instant;

use async_trait::async_trait;
use bytes::Bytes;
use cc_lb_upstream::SignedRequest;
use dashmap::DashMap;
use http::{HeaderMap, Request, Response};
use http_body_util::Full;
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::Connect;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use metrics::Unit;
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
#[cfg(test)]
use tokio::time::Instant;

use crate::attempt_rail::{DispatchBeforeError, DispatchDeadline};
use crate::dns_cache::{CachingDnsConnector, DnsCacheError, DnsResolverConfig, MetricDnsResolver};
use crate::instrumented_connector::InstrumentedHttpsConnector;
use crate::lifecycle::{Body, DispatchError, UpstreamDispatch};

const DEFAULT_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(90);

static REGISTER_BULKHEAD_METRICS: Once = Once::new();

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BulkheadRuntimeConfig {
    pub max_conns_per_upstream: u32,
    pub semaphore_permits: u32,
    pub acquire_timeout: Duration,
}

impl From<cc_lb_config::BulkheadConfig> for BulkheadRuntimeConfig {
    fn from(config: cc_lb_config::BulkheadConfig) -> Self {
        Self {
            max_conns_per_upstream: config.max_conns_per_upstream,
            semaphore_permits: config.semaphore_per_upstream,
            acquire_timeout: Duration::from_secs(1),
        }
    }
}

/// PINGs that find dead upstream HTTP/2 connections.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UpstreamKeepAlive {
    /// Time without data before a PING, or `None` to send none.
    interval: Option<Duration>,
    /// Time without an answer before the connection closes.
    timeout: Duration,
}

impl From<&cc_lb_config::TimeoutsConfig> for UpstreamKeepAlive {
    fn from(config: &cc_lb_config::TimeoutsConfig) -> Self {
        let interval = config.upstream_keepalive_interval_secs;
        Self {
            interval: (interval > 0).then(|| Duration::from_secs(interval)),
            timeout: Duration::from_secs(config.upstream_keepalive_timeout_secs),
        }
    }
}

impl Default for UpstreamKeepAlive {
    fn default() -> Self {
        Self::from(&cc_lb_config::TimeoutsConfig::default())
    }
}

#[derive(Debug, Error, Clone, Eq, PartialEq)]
pub enum BulkheadError {
    #[error("bulkhead queue full; retry after {retry_after:?}")]
    QueueFull { retry_after: Duration },
}

#[derive(Debug, Error)]
pub enum ExecuteError {
    #[error("bulkhead queue full; retry after {0:?}")]
    BulkheadFull(Duration),
    #[error(transparent)]
    Dispatch(#[from] DispatchError),
}

/// Records the capacity wait when dropped, so that a rejected or cancelled wait
/// counts as much as an admitted one.
struct BulkheadWait(Instant);

impl BulkheadWait {
    fn start() -> Self {
        Self(Instant::now())
    }
}

impl Drop for BulkheadWait {
    fn drop(&mut self) {
        crate::request_timing::record_bulkhead_wait(self.0.elapsed());
    }
}

pub struct Bulkhead {
    pub upstream_name: String,
    pub semaphore: Arc<Semaphore>,
    pub in_flight: AtomicU32,
    pub client: Arc<dyn UpstreamDispatch>,
    pub config: BulkheadRuntimeConfig,
}

impl Bulkhead {
    pub fn new(
        upstream_name: impl Into<String>,
        config: BulkheadRuntimeConfig,
        dispatcher: Arc<dyn UpstreamDispatch>,
    ) -> Arc<Self> {
        register_bulkhead_metrics();
        let bulkhead = Arc::new(Self {
            upstream_name: upstream_name.into(),
            semaphore: Arc::new(Semaphore::new(config.semaphore_permits as usize)),
            in_flight: AtomicU32::new(0),
            client: dispatcher,
            config,
        });
        bulkhead.emit_active(0);
        bulkhead
    }

    pub async fn execute(&self, signed: SignedRequest) -> Result<Response<Body>, ExecuteError> {
        let wait = BulkheadWait::start();
        let _guard = self.acquire().await.map_err(|source| match source {
            BulkheadError::QueueFull { retry_after } => ExecuteError::BulkheadFull(retry_after),
        })?;
        drop(wait);
        self.client
            .dispatch(signed)
            .await
            .map_err(ExecuteError::Dispatch)
    }

    /// Preserves the send deadline across the capacity wait without timing out
    /// HTTP once it starts.
    pub async fn execute_before(
        &self,
        signed: SignedRequest,
        deadline: &DispatchDeadline,
    ) -> Result<Response<Body>, DispatchBeforeError> {
        let wait = BulkheadWait::start();
        let _guard = self.acquire().await.map_err(|source| match source {
            BulkheadError::QueueFull { retry_after } => {
                DispatchBeforeError::Dispatch(DispatchError::BulkheadFull { retry_after })
            }
        })?;
        drop(wait);
        deadline.check()?;
        self.client.dispatch_before(signed, deadline).await
    }

    pub async fn acquire(&self) -> Result<BulkheadGuard<'_>, BulkheadError> {
        let permit = tokio::time::timeout(
            self.config.acquire_timeout,
            self.semaphore.clone().acquire_owned(),
        )
        .await
        .map_err(|_| BulkheadError::QueueFull {
            retry_after: self.config.acquire_timeout,
        })?
        .map_err(|_| BulkheadError::QueueFull {
            retry_after: self.config.acquire_timeout,
        })?;

        let active = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.emit_active(active);
        Ok(BulkheadGuard {
            bulkhead: self,
            _permit: permit,
        })
    }
    pub async fn acquire_owned(self: &Arc<Self>) -> Result<OwnedBulkheadGuard, BulkheadError> {
        let permit = tokio::time::timeout(
            self.config.acquire_timeout,
            self.semaphore.clone().acquire_owned(),
        )
        .await
        .map_err(|_| BulkheadError::QueueFull {
            retry_after: self.config.acquire_timeout,
        })?
        .map_err(|_| BulkheadError::QueueFull {
            retry_after: self.config.acquire_timeout,
        })?;

        let active = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.emit_active(active);
        Ok(OwnedBulkheadGuard {
            bulkhead: Arc::clone(self),
            _permit: permit,
        })
    }

    pub fn active(&self) -> u32 {
        self.in_flight.load(Ordering::SeqCst)
    }

    fn emit_active(&self, active: u32) {
        metrics::gauge!(
            "cc_lb_bulkhead_active",
            "upstream" => self.upstream_name.clone()
        )
        .set(f64::from(active));
    }
}

pub struct BulkheadGuard<'a> {
    bulkhead: &'a Bulkhead,
    _permit: OwnedSemaphorePermit,
}

impl Drop for BulkheadGuard<'_> {
    fn drop(&mut self) {
        let active = self
            .bulkhead
            .in_flight
            .fetch_sub(1, Ordering::SeqCst)
            .saturating_sub(1);
        self.bulkhead.emit_active(active);
    }
}
pub struct OwnedBulkheadGuard {
    bulkhead: Arc<Bulkhead>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for OwnedBulkheadGuard {
    fn drop(&mut self) {
        let active = self
            .bulkhead
            .in_flight
            .fetch_sub(1, Ordering::SeqCst)
            .saturating_sub(1);
        self.bulkhead.emit_active(active);
    }
}

#[derive(Default)]
pub struct BulkheadRegistry {
    pub map: DashMap<String, Arc<Bulkhead>>,
}

impl BulkheadRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bulkhead(
        &self,
        upstream_name: impl Into<String>,
        config: BulkheadRuntimeConfig,
    ) -> Arc<Bulkhead> {
        self.bulkhead_with_factory(upstream_name, config, || {
            make_default_dispatcher(config.max_conns_per_upstream as usize)
        })
    }

    pub fn bulkhead_with_dispatcher(
        &self,
        upstream_name: impl Into<String>,
        config: BulkheadRuntimeConfig,
        dispatcher: Arc<dyn UpstreamDispatch>,
    ) -> Arc<Bulkhead> {
        self.bulkhead_with_factory(upstream_name, config, || dispatcher)
    }

    pub fn bulkhead_with_factory<F>(
        &self,
        upstream_name: impl Into<String>,
        config: BulkheadRuntimeConfig,
        dispatcher_factory: F,
    ) -> Arc<Bulkhead>
    where
        F: FnOnce() -> Arc<dyn UpstreamDispatch>,
    {
        let upstream_name = upstream_name.into();
        self.map
            .entry(upstream_name.clone())
            .or_insert_with(|| Bulkhead::new(upstream_name, config, dispatcher_factory()))
            .clone()
    }

    /// Look up or initialize a bulkhead strictly for semaphore admission without
    /// allocating an HTTP connector or client pool (used for WebSocket admission).
    pub fn semaphore_only_bulkhead(
        &self,
        upstream_name: impl Into<String>,
        config: BulkheadRuntimeConfig,
    ) -> Arc<Bulkhead> {
        self.bulkhead_with_factory(upstream_name, config, || {
            Arc::new(SemaphoreOnlyNoopDispatch) as Arc<dyn UpstreamDispatch>
        })
    }

    pub fn evict(&self, upstream_name: &str) -> bool {
        self.map.remove(upstream_name).is_some()
    }

    pub fn retain_keys(&self, keep: impl Fn(&str) -> bool) {
        self.map.retain(|key, _| keep(key));
    }

    pub fn get(&self, upstream_name: &str) -> Option<Arc<Bulkhead>> {
        self.map
            .get(upstream_name)
            .map(|bulkhead| Arc::clone(bulkhead.value()))
    }
}

struct SemaphoreOnlyNoopDispatch;

#[async_trait]
impl UpstreamDispatch for SemaphoreOnlyNoopDispatch {
    async fn dispatch(&self, _request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        Err(DispatchError::Transport {
            source: Box::new(std::io::Error::other(
                "semaphore-only bulkhead has no HTTP dispatcher",
            )),
        })
    }
}

pub struct BulkheadDispatch {
    registry: Arc<BulkheadRegistry>,
    config: BulkheadRuntimeConfig,
    upstream_name: Arc<dyn Fn(&SignedRequest) -> String + Send + Sync>,
    dispatcher_factory: Arc<dyn Fn(usize) -> Arc<dyn UpstreamDispatch> + Send + Sync>,
}

impl BulkheadDispatch {
    pub fn new(
        registry: Arc<BulkheadRegistry>,
        config: BulkheadRuntimeConfig,
        upstream_name: Arc<dyn Fn(&SignedRequest) -> String + Send + Sync>,
    ) -> Self {
        Self::with_dispatcher_factory(
            registry,
            config,
            upstream_name,
            Arc::new(make_default_dispatcher),
        )
    }

    pub fn with_dispatcher_factory(
        registry: Arc<BulkheadRegistry>,
        config: BulkheadRuntimeConfig,
        upstream_name: Arc<dyn Fn(&SignedRequest) -> String + Send + Sync>,
        dispatcher_factory: Arc<dyn Fn(usize) -> Arc<dyn UpstreamDispatch> + Send + Sync>,
    ) -> Self {
        Self {
            registry,
            config,
            upstream_name,
            dispatcher_factory,
        }
    }

    fn bulkhead_for(&self, request: &SignedRequest) -> Arc<Bulkhead> {
        let upstream_name = (self.upstream_name)(request);
        let config = self.config;
        let dispatcher_factory = Arc::clone(&self.dispatcher_factory);
        self.registry
            .bulkhead_with_factory(upstream_name, config, || {
                dispatcher_factory(config.max_conns_per_upstream as usize)
            })
    }
}

#[async_trait]
impl UpstreamDispatch for BulkheadDispatch {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        let bulkhead = self.bulkhead_for(&request);
        bulkhead
            .execute(request)
            .await
            .map_err(dispatch_error_from_execute)
    }

    async fn dispatch_before(
        &self,
        request: SignedRequest,
        deadline: &DispatchDeadline,
    ) -> Result<Response<Body>, DispatchBeforeError> {
        self.bulkhead_for(&request)
            .execute_before(request, deadline)
            .await
    }
}

#[async_trait]
impl UpstreamDispatch for Bulkhead {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        self.execute(request)
            .await
            .map_err(dispatch_error_from_execute)
    }

    async fn dispatch_before(
        &self,
        request: SignedRequest,
        deadline: &DispatchDeadline,
    ) -> Result<Response<Body>, DispatchBeforeError> {
        self.execute_before(request, deadline).await
    }
}

#[async_trait]
impl UpstreamDispatch for Arc<Bulkhead> {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        self.execute(request)
            .await
            .map_err(dispatch_error_from_execute)
    }

    async fn dispatch_before(
        &self,
        request: SignedRequest,
        deadline: &DispatchDeadline,
    ) -> Result<Response<Body>, DispatchBeforeError> {
        self.execute_before(request, deadline).await
    }
}

pub fn make_default_dispatcher(max_idle_per_host: usize) -> Arc<dyn UpstreamDispatch> {
    let resolver =
        MetricDnsResolver::new(&DnsResolverConfig::default()).expect("default DNS resolver builds");
    make_shared_dispatcher(
        resolver,
        None,
        UpstreamKeepAlive::default(),
        max_idle_per_host,
    )
}

/// Builds a dispatcher sharing an existing DNS resolver cache and applying a
/// bounded TCP connect timeout and HTTP/2 keep-alive.
pub fn make_shared_dispatcher(
    dns_resolver: MetricDnsResolver,
    connect_timeout: Option<Duration>,
    keep_alive: UpstreamKeepAlive,
    max_idle_per_host: usize,
) -> Arc<dyn UpstreamDispatch> {
    let caching_http = CachingDnsConnector::from_metric_resolver(dns_resolver, connect_timeout);
    let connector = HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
        .expect("the aws-lc-rs provider supports rustls' default protocol versions")
        .https_or_http()
        .enable_http1()
        .enable_http2()
        .wrap_connector(caching_http);
    let connector = InstrumentedHttpsConnector::new(connector);
    tracing::info!("dispatcher built with caching DNS + instrumented HTTPS connector");
    Arc::new(HttpsHyperDispatcher {
        client: build_client(connector, max_idle_per_host, keep_alive),
    })
}

#[derive(Clone)]
struct HttpsHyperDispatcher {
    client: Client<
        InstrumentedHttpsConnector<hyper_rustls::HttpsConnector<CachingDnsConnector>>,
        Full<Bytes>,
    >,
}

#[async_trait]
impl UpstreamDispatch for HttpsHyperDispatcher {
    async fn dispatch(&self, request: SignedRequest) -> Result<Response<Body>, DispatchError> {
        dispatch_with_client(&self.client, request).await
    }
}

fn build_client<C>(
    connector: C,
    max_idle_per_host: usize,
    keep_alive: UpstreamKeepAlive,
) -> Client<C, Full<Bytes>>
where
    C: Connect + Clone + Send + Sync + 'static,
{
    let mut builder = Client::builder(TokioExecutor::new());
    builder.pool_idle_timeout(DEFAULT_POOL_IDLE_TIMEOUT);
    builder.pool_max_idle_per_host(max_idle_per_host);
    // Closes expired connections without waiting for the next request; idle
    // PINGs would otherwise keep them open indefinitely.
    builder.pool_timer(TokioTimer::new());
    builder.timer(TokioTimer::new());
    builder.http2_keep_alive_interval(keep_alive.interval);
    builder.http2_keep_alive_timeout(keep_alive.timeout);
    // hyper also counts a connection as idle once the pool has retired it, even
    // while its last response is still streaming.
    builder.http2_keep_alive_while_idle(true);
    builder.build(connector)
}

fn sanitized_url(url: &url::Url) -> String {
    let mut url = url.clone();
    url.set_query(None);
    url.set_fragment(None);
    url.into()
}

fn record_dispatch_failure(span: &tracing::Span, error_type: &str) {
    span.record("otel.status_code", "ERROR");
    span.record("error.type", error_type);
}

#[tracing::instrument(
    name = "proxy.dispatch",
    skip_all,
    fields(
        otel.kind = "client",
        otel.name = %request.method(),
        otel.status_code = tracing::field::Empty,
        error.type = tracing::field::Empty,
        http.request.method = %request.method(),
        http.response.status_code = tracing::field::Empty,
        server.address = request.url().host_str().unwrap_or_default(),
        server.port = i64::from(request.url().port_or_known_default().unwrap_or_default()),
        url.full = %sanitized_url(request.url()),
        url.path = request.url().path(),
    )
)]
pub(crate) async fn dispatch_with_client<C>(
    client: &Client<C, Full<Bytes>>,
    request: SignedRequest,
) -> Result<Response<Body>, DispatchError>
where
    C: Connect + Clone + Send + Sync + 'static,
{
    let span = tracing::Span::current();
    let keeps_client_trace = request.keeps_client_trace();
    let (url, method, headers, body) = request.into_parts();
    let uri = url.as_str().parse::<http::Uri>().map_err(|source| {
        record_dispatch_failure(&span, "invalid_uri");
        DispatchError::InvalidUri {
            reason: source.to_string(),
        }
    })?;

    let mut builder = Request::builder().method(method).uri(uri);
    copy_headers(headers, builder.headers_mut());
    if !keeps_client_trace && let Some(headers) = builder.headers_mut() {
        cc_lb_observability::inject_current_trace_context(headers);
    }
    let request = builder.body(Full::new(body)).map_err(|source| {
        record_dispatch_failure(&span, "request_build");
        DispatchError::RequestBuild {
            reason: source.to_string(),
        }
    })?;

    let response = client.request(request).await.map_err(|source| {
        if source.is_connect() {
            record_dispatch_failure(&span, "connect");
            DispatchError::Connect {
                source: Box::new(source),
            }
        } else {
            record_dispatch_failure(&span, "transport");
            DispatchError::Transport {
                source: Box::new(source),
            }
        }
    })?;
    crate::request_timing::finalize_connection_reused_if_unset();
    let status = response.status();
    span.record("http.response.status_code", i64::from(status.as_u16()));
    if status.is_client_error() || status.is_server_error() {
        record_dispatch_failure(&span, status.as_str());
    }
    let (parts, body) = response.into_parts();
    Ok(Response::from_parts(parts, Body::new(body)))
}

fn copy_headers(source: HeaderMap, target: Option<&mut HeaderMap>) {
    let Some(target) = target else {
        return;
    };

    // The ordinary Host header is derived from the request URI by the HTTP/1
    // client and replaced by `:authority` on HTTP/2; forwarding the
    // downstream value would point at the proxy's own address, and sending it
    // alongside `:authority` makes strict HTTP/2 servers reset the stream.
    for (name, value) in source {
        if let Some(name) = name
            && name != http::header::HOST
        {
            target.append(name, value);
        }
    }
}

fn dispatch_error_from_execute(error: ExecuteError) -> DispatchError {
    match error {
        ExecuteError::BulkheadFull(retry_after) => DispatchError::BulkheadFull { retry_after },
        ExecuteError::Dispatch(source) => source,
    }
}

fn register_bulkhead_metrics() {
    REGISTER_BULKHEAD_METRICS.call_once(|| {
        metrics::describe_gauge!(
            "cc_lb_bulkhead_active",
            Unit::Count,
            "Active in-flight upstream requests admitted by each bulkhead."
        );
    });
}

/// Stable classification of a transport-layer dispatch failure.
///
/// Derived only from typed `source()`/`get_ref()` chains — never from error
/// message text, which is platform- and locale-dependent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum TransportFailureKind {
    /// Name resolution failed; no TCP connect was attempted.
    Dns,
    /// The TCP connect was refused by the peer.
    ConnectionRefused,
    /// The TLS handshake failed after TCP connected.
    Tls,
    /// A timeout elapsed (connect timeout, or a hyper-level timeout).
    Timeout,
    /// The failure could not be attributed to a known typed cause.
    Unknown,
}

impl TransportFailureKind {
    /// Stable machine-readable name for metrics, logs, and persisted kinds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dns => "dns",
            Self::ConnectionRefused => "connection_refused",
            Self::Tls => "tls",
            Self::Timeout => "timeout",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for TransportFailureKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Maximum depth walked when traversing an error source chain.
const MAX_ERROR_CHAIN_DEPTH: usize = 8;

/// Classify a transport failure by walking its typed error chain.
///
/// Accepts any error in the chain: `DispatchError` itself (whose `source()`
/// yields the preserved transport error), the boxed transport source, or any
/// intermediate node. `io::Error` nodes are traversed via `get_ref()` because
/// `io::Error::source()` skips the wrapped error itself — that is where
/// `rustls::Error` and wrapped `DnsCacheError` values live. Chains deeper than
/// [`MAX_ERROR_CHAIN_DEPTH`] classify as [`TransportFailureKind::Unknown`].
pub(crate) fn classify_transport_error(error: &(dyn StdError + 'static)) -> TransportFailureKind {
    let mut current: Option<&(dyn StdError + 'static)> = Some(error);
    let mut depth = 0;
    while let Some(err) = current {
        if depth >= MAX_ERROR_CHAIN_DEPTH {
            break;
        }
        depth += 1;

        if err.is::<DnsCacheError>() {
            return TransportFailureKind::Dns;
        }
        if err.is::<rustls::Error>() {
            return TransportFailureKind::Tls;
        }
        if err.is::<tokio::time::error::Elapsed>() {
            return TransportFailureKind::Timeout;
        }
        if let Some(io_err) = err.downcast_ref::<std::io::Error>() {
            match io_err.kind() {
                std::io::ErrorKind::ConnectionRefused => {
                    return TransportFailureKind::ConnectionRefused;
                }
                std::io::ErrorKind::TimedOut => return TransportFailureKind::Timeout,
                _ => {}
            }
            // io::Error::source() skips the wrapped error itself; get_ref()
            // exposes it so wrapped rustls/DNS causes are still inspected.
            current = io_err
                .get_ref()
                .map(|inner| inner as &(dyn StdError + 'static))
                .or_else(|| err.source());
            continue;
        }
        if let Some(hyper_err) = err.downcast_ref::<hyper::Error>()
            && hyper_err.is_timeout()
        {
            return TransportFailureKind::Timeout;
        }
        current = err.source();
    }
    TransportFailureKind::Unknown
}

/// Render the preserved transport error chain as bounded display strings.
///
/// Returns each chain node's `Display` in outermost-first order, capped at
/// [`MAX_ERROR_CHAIN_DEPTH`] entries. Consecutive duplicates are dropped
/// (`io::Error` displays its wrapped error's message). Callers must still run
/// the result through `redact_internal_errors` before persisting.
pub(crate) fn transport_error_chain(error: &(dyn StdError + 'static)) -> Vec<String> {
    let mut chain = Vec::new();
    let mut current: Option<&(dyn StdError + 'static)> = Some(error);
    while let Some(err) = current {
        if chain.len() >= MAX_ERROR_CHAIN_DEPTH {
            break;
        }
        let rendered = err.to_string();
        if chain.last() != Some(&rendered) {
            chain.push(rendered);
        }
        current = match err.downcast_ref::<std::io::Error>() {
            Some(io_err) => io_err
                .get_ref()
                .map(|inner| inner as &(dyn StdError + 'static))
                .or_else(|| err.source()),
            None => err.source(),
        };
    }
    chain
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Context, Poll};
    use std::time::Duration;

    use async_trait::async_trait;
    use bytes::Bytes;
    use cc_lb_domain::{Principal, PrincipalKind, Upstream};
    use cc_lb_upstream::{
        DialectError, DialectShapeContext, RetryDecision, ShapedRequest, ShapedRequestBuilder,
        SignedRequest, Signer, SignerError, SigningCapability, UpstreamDialect, UpstreamError,
        shape_request, sign_request,
    };
    use flate2::{Compression, read::GzDecoder, write::GzEncoder};
    use http::{
        HeaderMap, HeaderValue, Method, Response,
        header::{CONTENT_ENCODING, HOST},
    };
    use http_body_util::BodyExt;
    use hyper::{server::conn::http1, service::service_fn};
    use hyper_util::client::legacy::connect::{Connected, Connection, HttpConnector};
    use hyper_util::rt::TokioIo;
    use tokio::net::TcpListener;
    use url::Url;

    use super::*;

    async fn with_timings<F, T>(
        fut: F,
    ) -> (
        T,
        cc_lb_proxy_telemetry::request_timing::RequestStageTimings,
    )
    where
        F: Future<Output = T>,
    {
        let ctx = Arc::new(std::sync::Mutex::new(
            cc_lb_proxy_telemetry::request_timing::RequestStageTimings::default(),
        ));
        let value = cc_lb_proxy_telemetry::request_timing::REQUEST_STAGE_TIMINGS
            .scope(ctx.clone(), fut)
            .await;
        let snapshot = ctx.lock().unwrap().clone();
        (value, snapshot)
    }

    #[tokio::test]
    async fn cancelled_bulkhead_wait_is_recorded() {
        let wait = async {
            let _wait = BulkheadWait::start();
            std::future::pending::<()>().await;
        };
        let ctx = Arc::new(std::sync::Mutex::new(
            cc_lb_proxy_telemetry::request_timing::RequestStageTimings::default(),
        ));
        let scoped = cc_lb_proxy_telemetry::request_timing::REQUEST_STAGE_TIMINGS
            .scope(Arc::clone(&ctx), wait);
        tokio::time::timeout(Duration::from_millis(30), scoped)
            .await
            .expect_err("the wait never completes");
        let waited = ctx.lock().unwrap().bulkhead_wait_ms;
        assert!(waited >= Some(25), "waited={waited:?}");
    }

    #[tokio::test]
    async fn no_contention_wait_ms_is_under_threshold() {
        let bulkhead = bulkhead_for_test(8);
        let (_, timings) = with_timings(async {
            bulkhead
                .execute(signed_request().await)
                .await
                .expect("bulkhead execute succeeds");
        })
        .await;

        assert!(
            timings.bulkhead_wait_ms.unwrap_or(0) <= 10,
            "expected <=10ms, got {:?}",
            timings.bulkhead_wait_ms
        );
    }

    #[tokio::test(start_paused = true)]
    async fn high_contention_forces_wait_ms() {
        let bulkhead = bulkhead_for_test(1);
        let permit_holder = bulkhead.acquire().await.expect("acquire");
        let release_handle = tokio::spawn(async {
            tokio::time::sleep(Duration::from_millis(100)).await;
        });

        let execute = with_timings(async {
            bulkhead
                .execute(signed_request().await)
                .await
                .expect("bulkhead execute succeeds");
        });
        tokio::pin!(execute);
        tokio::select! {
            release_result = release_handle => {
                release_result.expect("release task");
                drop(permit_holder);
            }
            _ = &mut execute => panic!("execute completed before permit release"),
        }
        let (_, timings) = execute.await;

        assert!(
            timings.bulkhead_wait_ms.unwrap_or(0) >= 90,
            "expected >=90ms wait, got {:?}",
            timings.bulkhead_wait_ms
        );
    }

    #[tokio::test]
    async fn bulkhead_outside_scope_does_not_panic() {
        let bulkhead = bulkhead_for_test(4);

        bulkhead
            .execute(signed_request().await)
            .await
            .expect("bulkhead execute succeeds");
    }

    #[tokio::test]
    async fn http_dispatcher_reuses_connection_without_corrupting_gzip_body() {
        let plaintext = Bytes::from_static(b"second response over the reused connection");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&plaintext).expect("gzip write succeeds");
        let compressed = Bytes::from(encoder.finish().expect("gzip finish succeeds"));

        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("test listener binds");
        let address = listener.local_addr().expect("listener address");
        let accepted_connections = Arc::new(AtomicUsize::new(0));
        let response_index = Arc::new(AtomicUsize::new(0));
        let server_compressed = compressed.clone();
        let server_connections = Arc::clone(&accepted_connections);
        let server_responses = Arc::clone(&response_index);
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("client connects");
            server_connections.fetch_add(1, Ordering::Relaxed);
            http1::Builder::new()
                .keep_alive(true)
                .serve_connection(
                    TokioIo::new(stream),
                    service_fn(move |_request| {
                        let index = server_responses.fetch_add(1, Ordering::Relaxed);
                        let body = if index == 0 {
                            Bytes::from_static(b"first response")
                        } else {
                            server_compressed.clone()
                        };
                        async move {
                            let mut response = Response::new(Full::new(body));
                            if index > 0 {
                                response
                                    .headers_mut()
                                    .insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
                            }
                            Ok::<_, std::convert::Infallible>(response)
                        }
                    }),
                )
                .await
                .expect("HTTP/1.1 connection serves both responses");
        });

        let client = build_client(HttpConnector::new(), 1, UpstreamKeepAlive::default());
        let base_url = Url::parse(&format!("http://{address}/")).expect("base URL parses");
        let first = tokio::time::timeout(
            Duration::from_secs(5),
            dispatch_with_client(&client, signed_request_for_url(base_url.clone()).await),
        )
        .await
        .expect("first dispatch completes")
        .expect("first dispatch succeeds");
        let first_body = first
            .into_body()
            .collect()
            .await
            .expect("first body reads")
            .to_bytes();
        assert_eq!(first_body, Bytes::from_static(b"first response"));

        let second = tokio::time::timeout(
            Duration::from_secs(5),
            dispatch_with_client(&client, signed_request_for_url(base_url).await),
        )
        .await
        .expect("second dispatch completes on the reusable connection")
        .expect("second dispatch succeeds");
        assert_eq!(
            second.headers().get(CONTENT_ENCODING),
            Some(&HeaderValue::from_static("gzip"))
        );
        let second_body = second
            .into_body()
            .collect()
            .await
            .expect("second body reads")
            .to_bytes();
        assert_eq!(second_body, compressed);

        let mut decoder = GzDecoder::new(second_body.as_ref());
        let mut decoded = Vec::new();
        decoder
            .read_to_end(&mut decoded)
            .expect("captured gzip body decompresses");
        assert_eq!(decoded, plaintext);
        assert_eq!(accepted_connections.load(Ordering::Relaxed), 1);
        assert_eq!(response_index.load(Ordering::Relaxed), 2);

        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn http1_dispatch_derives_host_from_url_authority() -> TestResult {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let (host_tx, mut host_rx) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let _ = http1::Builder::new()
                .serve_connection(
                    TokioIo::new(stream),
                    service_fn(move |request: Request<hyper::body::Incoming>| {
                        let hosts: Vec<HeaderValue> =
                            request.headers().get_all(HOST).iter().cloned().collect();
                        let _ = host_tx.send(hosts);
                        async move {
                            Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                                Bytes::from_static(b"ok"),
                            )))
                        }
                    }),
                )
                .await;
        });

        let mut downstream_headers = HeaderMap::new();
        downstream_headers.insert(HOST, HeaderValue::from_static("127.0.0.1:18489"));
        let client = build_client(HttpConnector::new(), 1, UpstreamKeepAlive::default());
        let base_url = Url::parse(&format!("http://{address}/"))?;
        let response = tokio::time::timeout(
            Duration::from_secs(5),
            dispatch_with_client(
                &client,
                signed_request_with_headers(base_url, downstream_headers).await?,
            ),
        )
        .await??;
        assert_eq!(response.status(), http::StatusCode::OK);
        let body = response.into_body().collect().await?.to_bytes();
        assert_eq!(body, Bytes::from_static(b"ok"));

        let hosts = tokio::time::timeout(Duration::from_secs(5), host_rx.recv())
            .await?
            .ok_or("server did not observe the request")?;
        assert_eq!(hosts, vec![HeaderValue::from_str(&address.to_string())?]);

        server.abort();
        let _ = server.await;
        Ok(())
    }

    #[tokio::test]
    async fn muse_dispatch_leaves_client_trace_headers_untouched() -> TestResult {
        use opentelemetry::trace::TracerProvider as _;
        use tracing_subscriber::layer::SubscriberExt as _;

        const CLIENT_TRACE: &str = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";

        let provider = opentelemetry_sdk::trace::SdkTracerProvider::builder().build();
        let _subscriber = tracing::subscriber::set_default(
            tracing_subscriber::Registry::default()
                .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("dispatch"))),
        );

        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let (trace_tx, mut trace_rx) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let trace_tx = trace_tx.clone();
                tokio::spawn(http1::Builder::new().serve_connection(
                    TokioIo::new(stream),
                    service_fn(move |request: Request<hyper::body::Incoming>| {
                        let traces: Vec<HeaderValue> = request
                            .headers()
                            .get_all("traceparent")
                            .iter()
                            .cloned()
                            .collect();
                        let _ = trace_tx.send(traces);
                        async move {
                            Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                                Bytes::from_static(b"ok"),
                            )))
                        }
                    }),
                ));
            }
        });

        let client = build_client(HttpConnector::new(), 1, UpstreamKeepAlive::default());
        let base_url = Url::parse(&format!("http://{address}/"))?;
        let mut client_trace = HeaderMap::new();
        client_trace.insert("traceparent", HeaderValue::from_static(CLIENT_TRACE));
        let muse = Upstream::MuseDirect { base_url: None };
        let anthropic = Upstream::AnthropicDirect { base_url: None };
        let mut observed = Vec::new();
        for (upstream, headers) in [
            (&muse, client_trace),
            (&muse, HeaderMap::new()),
            (&anthropic, HeaderMap::new()),
        ] {
            let request = signed_request_for_upstream(upstream, base_url.clone(), headers).await?;
            tokio::time::timeout(
                Duration::from_secs(5),
                dispatch_with_client(&client, request),
            )
            .await??;
            observed.push(trace_rx.recv().await.ok_or("server saw no request")?);
        }
        assert_eq!(observed[0], [HeaderValue::from_static(CLIENT_TRACE)]);
        assert!(observed[1].is_empty(), "a trace was synthesized");
        // Other providers prove that trace propagation was active.
        assert_eq!(observed[2].len(), 1);

        server.abort();
        let _ = server.await;
        Ok(())
    }

    #[tokio::test]
    async fn http2_dispatch_omits_ordinary_host_and_keeps_authority() -> TestResult {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let (observed_tx, mut observed_rx) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let Ok(mut connection) = h2::server::handshake(stream).await else {
                return;
            };
            // Each stream is served on its own task so `accept` keeps driving
            // the connection (and thus the request bodies) concurrently.
            while let Some(accepted) = connection.accept().await {
                let observed_tx = observed_tx.clone();
                tokio::spawn(async move {
                    let _ = observed_tx.send(serve_h2_stream(accepted).await);
                });
            }
        });

        let mut builder = Client::builder(TokioExecutor::new());
        builder.http2_only(true);
        let client: Client<HttpConnector, Full<Bytes>> = builder.build(HttpConnector::new());
        let base_url = Url::parse(&format!("http://{address}/"))?;
        let url_authority = address.to_string();

        for incoming_host in [url_authority.as_str(), "127.0.0.1:18489"] {
            let mut downstream_headers = HeaderMap::new();
            downstream_headers.insert(HOST, HeaderValue::from_str(incoming_host)?);
            let request = signed_request_with_headers(base_url.clone(), downstream_headers).await?;
            let dispatched = tokio::time::timeout(
                Duration::from_secs(5),
                dispatch_with_client(&client, request),
            )
            .await?;
            let response = match dispatched {
                Ok(response) => response,
                Err(error) if is_h2_protocol_error(&error) => {
                    return Err(format!(
                        "incoming Host {incoming_host} caused an HTTP/2 PROTOCOL_ERROR reset: {error}"
                    )
                    .into());
                }
                Err(error) => return Err(error.into()),
            };
            assert_eq!(response.version(), http::Version::HTTP_2);
            assert_eq!(response.status(), http::StatusCode::OK);
            let body = response.into_body().collect().await?.to_bytes();
            assert_eq!(body, Bytes::from_static(b"ok"));

            let (authority, hosts) =
                tokio::time::timeout(Duration::from_secs(5), observed_rx.recv())
                    .await?
                    .ok_or("server did not observe the request")??;
            assert_eq!(
                authority.as_deref(),
                Some(url_authority.as_str()),
                "incoming Host {incoming_host} must not change :authority"
            );
            assert!(
                hosts.is_empty(),
                "incoming Host {incoming_host} leaked ordinary host field(s): {hosts:?}"
            );
        }

        server.abort();
        let _ = server.await;
        Ok(())
    }

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    type ObservedH2Request = Result<(Option<String>, Vec<HeaderValue>), String>;

    async fn serve_h2_stream(
        accepted: Result<(Request<h2::RecvStream>, h2::server::SendResponse<Bytes>), h2::Error>,
    ) -> ObservedH2Request {
        let (request, mut respond) = accepted.map_err(|error| error.to_string())?;
        let authority = request.uri().authority().map(ToString::to_string);
        let hosts: Vec<HeaderValue> = request.headers().get_all(HOST).iter().cloned().collect();
        let mut body = request.into_body();
        while let Some(chunk) = body.data().await {
            let chunk = chunk.map_err(|error| error.to_string())?;
            body.flow_control()
                .release_capacity(chunk.len())
                .map_err(|error| error.to_string())?;
        }
        let response = Response::builder()
            .status(http::StatusCode::OK)
            .body(())
            .map_err(|error| error.to_string())?;
        let mut send = respond
            .send_response(response, false)
            .map_err(|error| error.to_string())?;
        send.send_data(Bytes::from_static(b"ok"), true)
            .map_err(|error| error.to_string())?;
        Ok((authority, hosts))
    }

    fn is_h2_protocol_error(error: &DispatchError) -> bool {
        let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
        while let Some(cause) = current {
            if cause
                .downcast_ref::<h2::Error>()
                .and_then(h2::Error::reason)
                == Some(h2::Reason::PROTOCOL_ERROR)
            {
                return true;
            }
            current = cause.source();
        }
        false
    }

    fn bulkhead_for_test(semaphore_permits: u32) -> Arc<Bulkhead> {
        Bulkhead::new(
            "test-upstream",
            BulkheadRuntimeConfig {
                max_conns_per_upstream: semaphore_permits,
                semaphore_permits,
                acquire_timeout: Duration::from_secs(1),
            },
            Arc::new(NoopDispatch),
        )
    }

    struct NoopDispatch;

    #[async_trait]
    impl UpstreamDispatch for NoopDispatch {
        async fn dispatch(&self, _request: SignedRequest) -> Result<Response<Body>, DispatchError> {
            Ok(Response::new(Body::from(Bytes::new())))
        }
    }

    async fn signed_request() -> SignedRequest {
        signed_request_for_url(Url::parse("http://upstream.local/").expect("test URL parses")).await
    }

    async fn signed_request_for_url(base_url: Url) -> SignedRequest {
        signed_request_with_headers(base_url, HeaderMap::new())
            .await
            .expect("test request shapes and signs")
    }

    async fn signed_request_with_headers(
        base_url: Url,
        downstream_headers: HeaderMap,
    ) -> Result<SignedRequest, Box<dyn std::error::Error + Send + Sync>> {
        let upstream = Upstream::AnthropicDirect { base_url: None };
        signed_request_for_upstream(&upstream, base_url, downstream_headers).await
    }

    async fn signed_request_for_upstream(
        upstream: &Upstream,
        base_url: Url,
        downstream_headers: HeaderMap,
    ) -> Result<SignedRequest, Box<dyn std::error::Error + Send + Sync>> {
        let context = DialectShapeContext {
            request_id: "test-request".to_owned(),
            downstream_headers,
            method: Method::POST,
            path: "/v1/messages".to_owned(),
            query: None,
            body_bytes: Bytes::from_static(br#"{"model":"claude-test","messages":[]}"#),
        };
        let principal = Principal {
            id: "principal-test".to_owned(),
            kind: PrincipalKind::ApiKey,
        };
        let shaped = shape_request(
            &PassthroughDialect { base_url },
            &context,
            upstream,
            &principal,
        )?;

        Ok(sign_request(&NoopSigner, shaped).await?)
    }

    struct PassthroughDialect {
        base_url: Url,
    }

    impl UpstreamDialect for PassthroughDialect {
        fn shape(
            &self,
            context: &DialectShapeContext,
            _upstream: &Upstream,
            _principal: &Principal,
            builder: &mut ShapedRequestBuilder,
        ) -> Result<ShapedRequest, DialectError> {
            let mut url = self.base_url.clone();
            url.set_path(context.path.trim_start_matches('/'));
            url.set_query(context.query.as_deref());
            Ok(builder.shaped_request(
                url,
                context.method.clone(),
                context.downstream_headers.clone(),
                context.body_bytes.clone(),
            ))
        }
    }

    struct NoopSigner;

    #[async_trait]
    impl Signer for NoopSigner {
        async fn sign(
            &self,
            shaped: ShapedRequest,
            capability: &mut SigningCapability,
        ) -> Result<SignedRequest, SignerError> {
            Ok(SignedRequest::from_shaped(shaped, capability))
        }

        async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
            RetryDecision::Fail
        }
    }

    #[test]
    fn classify_dns_error_wrapped_in_io() {
        // Mirrors hyper's ConnectError("dns error", DnsCacheError): the DNS
        // error sits inside an opaque wrapper, reachable via get_ref/source.
        let dns = DnsCacheError::Resolve {
            host: "example.invalid".to_owned(),
            message: "no records".to_owned(),
        };
        let wrapped = std::io::Error::other(dns);

        assert_eq!(
            classify_transport_error(&wrapped),
            TransportFailureKind::Dns
        );
    }

    #[test]
    fn classify_connection_refused_io_error() {
        let err = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);

        assert_eq!(
            classify_transport_error(&err),
            TransportFailureKind::ConnectionRefused
        );
    }

    #[test]
    fn classify_tls_error_wrapped_in_io() {
        // hyper-rustls surfaces handshake failures as
        // io::Error::other(io::Error::other(rustls::Error)).
        let tls = rustls::Error::HandshakeNotComplete;
        let wrapped = std::io::Error::other(std::io::Error::other(tls));

        assert_eq!(
            classify_transport_error(&wrapped),
            TransportFailureKind::Tls
        );
    }

    #[tokio::test(start_paused = true)]
    async fn classify_timeout_from_elapsed_and_timed_out_kind() {
        let elapsed = tokio::time::timeout(Duration::from_secs(1), async {
            tokio::time::sleep(Duration::from_secs(60)).await;
        })
        .await
        .expect_err("timeout elapses under paused time");
        // hyper wraps connect timeouts as io::Error::new(TimedOut, Elapsed).
        let wrapped = std::io::Error::new(std::io::ErrorKind::TimedOut, elapsed);

        assert_eq!(
            classify_transport_error(&wrapped),
            TransportFailureKind::Timeout
        );

        let bare = std::io::Error::from(std::io::ErrorKind::TimedOut);
        assert_eq!(
            classify_transport_error(&bare),
            TransportFailureKind::Timeout
        );
    }

    #[test]
    fn classify_unknown_for_untyped_error() {
        let err = std::io::Error::other("mystery");

        assert_eq!(
            classify_transport_error(&err),
            TransportFailureKind::Unknown
        );
    }

    #[test]
    fn classify_walks_dispatch_error_source_chain() {
        // A DispatchError whose source is a boxed transport error classifies
        // through the enum's own source() link.
        let err = DispatchError::Transport {
            source: Box::new(std::io::Error::from(std::io::ErrorKind::ConnectionRefused)),
        };

        assert_eq!(
            classify_transport_error(&err),
            TransportFailureKind::ConnectionRefused
        );
    }

    #[test]
    fn transport_error_chain_renders_outermost_first_and_dedups() {
        let inner = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        let outer = std::io::Error::other(inner);

        let chain = transport_error_chain(&outer);

        assert_eq!(chain.len(), 1, "io::Error displays its inner message");
        assert!(chain[0].contains("refused"), "got {chain:?}");
    }

    #[test]
    fn transport_error_chain_preserves_multi_level_causes() {
        let leaf = DnsCacheError::Resolve {
            host: "example.invalid".to_owned(),
            message: "no records".to_owned(),
        };
        let mid = std::io::Error::other(leaf);
        let outer = DispatchError::Transport {
            source: Box::new(mid),
        };

        let chain = transport_error_chain(&outer);

        assert_eq!(chain.len(), 2, "got {chain:?}");
        assert!(
            chain[0].contains("upstream dispatch failed"),
            "got {chain:?}"
        );
        assert!(chain[1].contains("dns resolution failed"), "got {chain:?}");
    }

    #[tokio::test]
    async fn http1_dispatch_preserves_shaped_cloudflare_access_headers() -> TestResult {
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper_util::rt::TokioIo;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = listener.local_addr()?;
        let (headers_tx, mut headers_rx) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let _ = http1::Builder::new()
                .serve_connection(
                    TokioIo::new(stream),
                    service_fn(move |request: Request<hyper::body::Incoming>| {
                        let _ = headers_tx.send(request.headers().clone());
                        async move {
                            Ok::<_, std::convert::Infallible>(Response::new(Full::new(
                                Bytes::from_static(b"ok"),
                            )))
                        }
                    }),
                )
                .await;
        });

        let mut downstream_headers = HeaderMap::new();
        downstream_headers.insert(
            "cf-access-client-id",
            http::HeaderValue::from_static("shape-client-id"),
        );
        downstream_headers.insert(
            "cf-access-client-secret",
            http::HeaderValue::from_static("shape-client-secret"),
        );
        let client = build_client(HttpConnector::new(), 1, UpstreamKeepAlive::default());
        let base_url = Url::parse(&format!("http://{address}/"))?;
        let response = tokio::time::timeout(
            Duration::from_secs(5),
            dispatch_with_client(
                &client,
                signed_request_with_headers(base_url, downstream_headers).await?,
            ),
        )
        .await??;
        assert_eq!(response.status(), http::StatusCode::OK);

        let observed = tokio::time::timeout(Duration::from_secs(5), headers_rx.recv())
            .await?
            .ok_or("server did not observe the request")?;
        assert_eq!(
            observed
                .get("cf-access-client-id")
                .and_then(|v| v.to_str().ok()),
            Some("shape-client-id"),
            "Shape-generated CF-Access-Client-Id must survive outbound dispatch"
        );
        assert_eq!(
            observed
                .get("cf-access-client-secret")
                .and_then(|v| v.to_str().ok()),
            Some("shape-client-secret"),
            "Shape-generated CF-Access-Client-Secret must survive outbound dispatch"
        );

        server.abort();
        let _ = server.await;
        Ok(())
    }

    /// Client end of an in-memory connection that negotiated HTTP/2.
    struct H2Io(TokioIo<tokio::io::DuplexStream>);

    impl hyper::rt::Read for H2Io {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: hyper::rt::ReadBufCursor<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.0).poll_read(cx, buf)
        }
    }

    impl hyper::rt::Write for H2Io {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Pin::new(&mut self.0).poll_write(cx, buf)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.0).poll_flush(cx)
        }

        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.0).poll_shutdown(cx)
        }
    }

    impl Connection for H2Io {
        fn connected(&self) -> Connected {
            Connected::new().negotiated_h2()
        }
    }

    /// HTTP/2 upstream on in-memory connections, so paused Tokio time drives
    /// every connection timer.
    struct H2Upstream {
        requests: tokio::sync::mpsc::UnboundedReceiver<h2::server::SendResponse<Bytes>>,
        opened: Arc<AtomicUsize>,
        closed: Arc<tokio::sync::Notify>,
        /// Makes the current connection stop reading and writing without closing,
        /// like a path that drops every packet.
        go_dark: Arc<tokio::sync::Notify>,
    }

    impl H2Upstream {
        fn start(
            keep_alive: UpstreamKeepAlive,
        ) -> (
            Client<impl Connect + Clone + Send + Sync + 'static, Full<Bytes>>,
            Self,
        ) {
            let (requests_tx, requests) = tokio::sync::mpsc::unbounded_channel();
            let upstream = Self {
                requests,
                opened: Arc::default(),
                closed: Arc::default(),
                go_dark: Arc::default(),
            };
            let opened = Arc::clone(&upstream.opened);
            let closed = Arc::clone(&upstream.closed);
            let go_dark = Arc::clone(&upstream.go_dark);
            let connector = tower::service_fn(move |_: http::Uri| {
                opened.fetch_add(1, Ordering::Relaxed);
                let (client_io, server_io) = tokio::io::duplex(64 * 1024);
                let requests_tx = requests_tx.clone();
                let closed = Arc::clone(&closed);
                let go_dark = Arc::clone(&go_dark);
                tokio::spawn(async move {
                    let mut connection = h2::server::handshake(server_io)
                        .await
                        .expect("HTTP/2 handshake");
                    loop {
                        tokio::select! {
                            biased;
                            () = go_dark.notified() => std::future::pending().await,
                            accepted = connection.accept() => {
                                let Some(Ok((_, respond))) = accepted else { break };
                                requests_tx.send(respond).expect("test receives requests");
                            }
                        }
                    }
                    closed.notify_one();
                });
                std::future::ready(Ok::<_, std::io::Error>(H2Io(TokioIo::new(client_io))))
            });
            (build_client(connector, 1, keep_alive), upstream)
        }

        async fn next_request(&mut self) -> h2::server::SendResponse<Bytes> {
            self.requests.recv().await.expect("upstream is running")
        }
    }

    async fn dispatch_h2(
        client: &Client<impl Connect + Clone + Send + Sync + 'static, Full<Bytes>>,
    ) -> Result<Response<Body>, DispatchError> {
        let url = Url::parse("http://upstream.test/v1/messages").expect("URL parses");
        dispatch_with_client(client, signed_request_for_url(url).await).await
    }

    async fn complete_h2_request(
        client: &Client<impl Connect + Clone + Send + Sync + 'static, Full<Bytes>>,
        upstream: &mut H2Upstream,
    ) -> TestResult {
        let (response, ()) = tokio::join!(dispatch_h2(client), async {
            upstream
                .next_request()
                .await
                .send_response(Response::new(()), true)
                .expect("response headers are sent");
        });
        assert_eq!(response?.version(), http::Version::HTTP_2);
        Ok(())
    }

    const H2_TEST_DEADLINE: Duration = Duration::from_secs(600);
    /// A dead connection closes 50 seconds after its last frame. The extra second
    /// absorbs timer rounding.
    const H2_DEAD_WITHIN: Duration = Duration::from_secs(51);

    #[tokio::test(start_paused = true)]
    async fn dead_idle_http2_connection_is_replaced_before_the_pool_expires_it() -> TestResult {
        let (client, mut upstream) = H2Upstream::start(UpstreamKeepAlive::default());
        complete_h2_request(&client, &mut upstream).await?;

        upstream.go_dark.notify_one();
        tokio::time::sleep(H2_DEAD_WITHIN).await;

        tokio::time::timeout(
            H2_TEST_DEADLINE,
            complete_h2_request(&client, &mut upstream),
        )
        .await??;
        assert_eq!(upstream.opened.load(Ordering::Relaxed), 2);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn request_on_a_dead_http2_connection_fails_as_a_timeout_without_a_replay() -> TestResult
    {
        let (client, mut upstream) = H2Upstream::start(UpstreamKeepAlive::default());
        complete_h2_request(&client, &mut upstream).await?;

        upstream.go_dark.notify_one();
        let sent = Instant::now();
        let error = tokio::time::timeout(H2_TEST_DEADLINE, dispatch_h2(&client))
            .await?
            .expect_err("nothing answers on the dead connection");
        let waited = sent.elapsed();
        assert!(
            (Duration::from_secs(50)..=H2_DEAD_WITHIN).contains(&waited),
            "{waited:?}"
        );

        // `Connect` would let the lifecycle resend a request the upstream may
        // already have accepted.
        assert!(
            matches!(error, DispatchError::Transport { .. }),
            "{error:?}"
        );
        assert_eq!(
            classify_transport_error(&error),
            TransportFailureKind::Timeout
        );
        assert_eq!(upstream.opened.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn configured_keep_alive_decides_when_a_dead_connection_closes() -> TestResult {
        // The upstream answers for 12 seconds first. The last PING it answers
        // depends on the interval alone, so swapped settings also fail.
        for (interval_secs, timeout_secs, closes_after) in
            [(5, 40, Some(43)), (60, 2, Some(50)), (0, 20, None)]
        {
            let config = cc_lb_config::TimeoutsConfig {
                upstream_keepalive_interval_secs: interval_secs,
                upstream_keepalive_timeout_secs: timeout_secs,
                ..Default::default()
            };
            let (client, mut upstream) = H2Upstream::start(UpstreamKeepAlive::from(&config));
            complete_h2_request(&client, &mut upstream).await?;
            tokio::time::sleep(Duration::from_secs(12)).await;

            upstream.go_dark.notify_one();
            let sent = Instant::now();
            let outcome = tokio::time::timeout(H2_TEST_DEADLINE, dispatch_h2(&client)).await;
            let waited = sent.elapsed();
            match closes_after {
                Some(secs) => {
                    assert!(
                        matches!(outcome, Ok(Err(_))),
                        "{interval_secs}s: {outcome:?}"
                    );
                    assert!(
                        (Duration::from_secs(secs)..=Duration::from_secs(secs + 1))
                            .contains(&waited),
                        "{interval_secs}s: {waited:?}"
                    );
                }
                // Without PINGs only the caller's own deadline ends the wait.
                None => assert!(outcome.is_err(), "{outcome:?}"),
            }
        }
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn silent_http2_response_ends_only_when_the_upstream_stops_answering() -> TestResult {
        let (client, mut upstream) = H2Upstream::start(UpstreamKeepAlive::default());
        let (response, mut stream) = tokio::join!(dispatch_h2(&client), async {
            upstream
                .next_request()
                .await
                .send_response(Response::new(()), false)
                .expect("response headers are sent")
        });
        let mut body = response?.into_body();

        // Longer than the pool keeps the connection, so this also covers a
        // stream that outlives its pool entry.
        tokio::time::sleep(2 * DEFAULT_POOL_IDLE_TIMEOUT + H2_TEST_DEADLINE).await;
        stream.send_data(Bytes::from_static(b"late"), false)?;
        let frame = body.frame().await.ok_or("stream ended early")??;
        assert_eq!(frame.into_data().ok(), Some(Bytes::from_static(b"late")));

        upstream.go_dark.notify_one();
        let went_dark = Instant::now();
        let ended = tokio::time::timeout(H2_TEST_DEADLINE, body.frame()).await?;
        assert!(matches!(ended, Some(Err(_))), "{ended:?}");
        let waited = went_dark.elapsed();
        assert!(waited <= H2_DEAD_WITHIN, "{waited:?}");
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn idle_http2_connection_is_reused_then_closes_without_another_request() -> TestResult {
        let without_pings = UpstreamKeepAlive {
            interval: None,
            ..Default::default()
        };
        // The pool sweeps every 90 seconds, so these gaps put the last use just
        // after one sweep and just before the next.
        for (gap_secs, keep_alive) in [
            (1, UpstreamKeepAlive::default()),
            (89, UpstreamKeepAlive::default()),
            (1, without_pings),
        ] {
            let (client, mut upstream) = H2Upstream::start(keep_alive);
            complete_h2_request(&client, &mut upstream).await?;
            tokio::time::sleep(Duration::from_secs(gap_secs)).await;
            complete_h2_request(&client, &mut upstream).await?;
            assert_eq!(upstream.opened.load(Ordering::Relaxed), 1);

            let last_used = Instant::now();
            tokio::time::timeout(H2_TEST_DEADLINE, upstream.closed.notified()).await?;
            let idle = last_used.elapsed();
            assert!(
                (Duration::from_secs(90)..=Duration::from_secs(180)).contains(&idle),
                "gap={gap_secs}s idle={idle:?}"
            );
        }
        Ok(())
    }
}
