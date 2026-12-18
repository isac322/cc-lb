use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use serde::Deserialize;
use tokio::sync::Mutex;
use url::{Host, Url};

use crate::jws::{JwsKey, MAX_JWKS_BODY_BYTES, parse_jwks_bytes};

const DEFAULT_TTL: Duration = Duration::from_secs(60 * 60);
const DEFAULT_MAX_STALE_KEY_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const UNKNOWN_KID_COOLDOWN: Duration = Duration::from_secs(5 * 60);
const MAX_TRACKED_UNKNOWN_KIDS: usize = 256;
const MISS_REFETCH_BURST: u32 = 3;
const MISS_REFETCH_REFILL_INTERVAL: Duration = Duration::from_secs(10);
const INITIAL_FAILURE_BACKOFF: Duration = Duration::from_secs(2);
const MAX_FAILURE_BACKOFF: Duration = Duration::from_secs(30);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JwksFetchPolicy {
    pub allow_loopback_http: bool,
    pub allow_private_ips: bool,
    pub allow_env_proxy: bool,
}

impl JwksFetchPolicy {
    pub const fn strict() -> Self {
        Self {
            allow_loopback_http: false,
            allow_private_ips: false,
            allow_env_proxy: false,
        }
    }

    pub const fn https_or_loopback_http() -> Self {
        Self {
            allow_loopback_http: true,
            allow_private_ips: false,
            allow_env_proxy: false,
        }
    }

    #[must_use]
    pub const fn with_allow_env_proxy(mut self, allow: bool) -> Self {
        self.allow_env_proxy = allow;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JwksSource {
    JwksUrl(String),
    OidcDiscovery { issuer_url: String },
    Inline(String),
}

fn is_loopback_hostname(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    lower == "localhost" || lower == "127.0.0.1" || lower == "::1" || lower == "[::1]"
}

pub fn is_forbidden_ip(ip: IpAddr, policy: JwksFetchPolicy) -> bool {
    let v4 = match ip {
        IpAddr::V4(addr) => addr,
        IpAddr::V6(addr) => {
            if let Some(mapped) = addr.to_ipv4_mapped() {
                return is_forbidden_ipv4(mapped, policy);
            }
            if addr.is_loopback() {
                return !policy.allow_loopback_http && !policy.allow_private_ips;
            }
            if addr.is_unspecified() || addr.is_multicast() {
                return true;
            }
            // Unique local fc00::/7 or link-local fe80::/10
            let segments = addr.segments();
            let is_ula = (segments[0] & 0xfe00) == 0xfc00;
            let is_link_local = (segments[0] & 0xffc0) == 0xfe80;
            return (is_ula || is_link_local) && !policy.allow_private_ips;
        }
    };
    is_forbidden_ipv4(v4, policy)
}

fn is_forbidden_ipv4(ip: Ipv4Addr, policy: JwksFetchPolicy) -> bool {
    if ip.is_loopback() {
        return !policy.allow_loopback_http && !policy.allow_private_ips;
    }
    if ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast() {
        return true;
    }
    // Always block link-local / cloud metadata 169.254.0.0/16 unless explicitly opted in.
    if ip.is_link_local() {
        return !policy.allow_private_ips;
    }
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 0b0100_0000;
    let is_this_net = octets[0] == 0;
    let is_benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19);
    (ip.is_private() || is_cgnat || is_this_net || is_benchmark) && !policy.allow_private_ips
}

pub fn validate_oidc_url(raw_url: &str, policy: JwksFetchPolicy) -> Result<Url, JwksError> {
    let url = Url::parse(raw_url).map_err(|_| JwksError::UnsafeUrl(raw_url.to_owned()))?;
    let host_str = url
        .host_str()
        .ok_or_else(|| JwksError::UnsafeUrl(raw_url.to_owned()))?;
    match url.scheme() {
        "https" => {}
        "http" if policy.allow_loopback_http && is_loopback_hostname(host_str) => {}
        _ => return Err(JwksError::UnsafeUrl(raw_url.to_owned())),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(JwksError::UnsafeUrl(raw_url.to_owned()));
    }
    match url.host() {
        Some(Host::Ipv4(ip)) if is_forbidden_ip(IpAddr::V4(ip), policy) => {
            return Err(JwksError::UnsafeUrl(raw_url.to_owned()));
        }
        Some(Host::Ipv6(ip)) if is_forbidden_ip(IpAddr::V6(ip), policy) => {
            return Err(JwksError::UnsafeUrl(raw_url.to_owned()));
        }
        Some(_) => {}
        None => return Err(JwksError::UnsafeUrl(raw_url.to_owned())),
    }
    Ok(url)
}

struct SsrfGuardedResolver {
    policy: JwksFetchPolicy,
}

impl Resolve for SsrfGuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let policy = self.policy;
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|err| Box::new(err) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            let filtered: Vec<SocketAddr> = addrs
                .into_iter()
                .filter(|addr| !is_forbidden_ip(addr.ip(), policy))
                .collect();
            if filtered.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "resolved IP blocked by OIDC SSRF policy",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            Ok(Box::new(filtered.into_iter()) as Addrs)
        })
    }
}

struct MissRefetchBucket {
    tokens: u32,
    burst: u32,
    refill_interval: Duration,
    last_refill: Option<Instant>,
}

impl MissRefetchBucket {
    fn new(burst: u32, refill_interval: Duration) -> Self {
        Self {
            tokens: burst,
            burst,
            refill_interval,
            last_refill: None,
        }
    }

    fn try_consume(&mut self, now: Instant) -> bool {
        let last_refill = *self.last_refill.get_or_insert(now);
        if self.refill_interval.is_zero() {
            return true;
        }
        let elapsed_nanos = now.saturating_duration_since(last_refill).as_nanos();
        let interval_nanos = self.refill_interval.as_nanos();
        let refills = u32::try_from(elapsed_nanos / interval_nanos).unwrap_or(u32::MAX);
        if refills > 0 {
            self.tokens = self.tokens.saturating_add(refills).min(self.burst);
            let advance_nanos = u128::from(refills).saturating_mul(interval_nanos);
            let advance = Duration::from_nanos(u64::try_from(advance_nanos).unwrap_or(u64::MAX));
            self.last_refill = Some(last_refill + advance);
        }
        if self.tokens == 0 {
            return false;
        }
        self.tokens -= 1;
        true
    }
}

struct FailureBackoffState {
    consecutive_failures: u32,
    next_retry_at: Option<Instant>,
    initial: Duration,
    max: Duration,
}

impl FailureBackoffState {
    fn new(initial: Duration, max: Duration) -> Self {
        Self {
            consecutive_failures: 0,
            next_retry_at: None,
            initial,
            max,
        }
    }

    fn is_active(&self, now: Instant) -> bool {
        self.next_retry_at.is_some_and(|retry_at| now < retry_at)
    }

    fn record_failure(&mut self, now: Instant) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let shift = self.consecutive_failures.saturating_sub(1).min(16);
        let delay = self
            .initial
            .checked_mul(1_u32 << shift)
            .unwrap_or(self.max)
            .min(self.max);
        self.next_retry_at = Some(now + delay);
    }

    fn clear(&mut self) {
        self.consecutive_failures = 0;
        self.next_retry_at = None;
    }
}

pub struct JwksCache {
    source: JwksSource,
    policy: JwksFetchPolicy,
    client: Option<reqwest::Client>,
    keys: ArcSwap<HashMap<String, Arc<JwsKey>>>,
    fetched_at: StdMutex<Option<Instant>>,
    unknown_kids: StdMutex<HashMap<String, Instant>>,
    unknown_kid_cooldown: Duration,
    miss_refetch_bucket: StdMutex<MissRefetchBucket>,
    failure_backoff: StdMutex<FailureBackoffState>,
    ttl: Duration,
    max_stale_age: Duration,
    refresh_lock: Mutex<()>,
}

impl JwksCache {
    pub fn new(url: String) -> Self {
        Self::with_source_and_policy(JwksSource::JwksUrl(url), JwksFetchPolicy::strict())
    }

    pub fn with_policy(url: String, policy: JwksFetchPolicy) -> Self {
        Self::with_source_and_policy(JwksSource::JwksUrl(url), policy)
    }

    pub fn with_source_and_policy(source: JwksSource, policy: JwksFetchPolicy) -> Self {
        Self::with_timings(
            source,
            policy,
            DEFAULT_TTL,
            UNKNOWN_KID_COOLDOWN,
            MISS_REFETCH_BURST,
            MISS_REFETCH_REFILL_INTERVAL,
            INITIAL_FAILURE_BACKOFF,
            MAX_FAILURE_BACKOFF,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_timings(
        source: JwksSource,
        policy: JwksFetchPolicy,
        ttl: Duration,
        unknown_kid_cooldown: Duration,
        miss_refetch_burst: u32,
        miss_refetch_refill_interval: Duration,
        initial_failure_backoff: Duration,
        max_failure_backoff: Duration,
    ) -> Self {
        let client = match &source {
            JwksSource::Inline(_) => None,
            JwksSource::JwksUrl(_) | JwksSource::OidcDiscovery { .. } => {
                let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
                let mut builder = reqwest::Client::builder()
                    .timeout(REQUEST_TIMEOUT)
                    .redirect(reqwest::redirect::Policy::none());
                if !policy.allow_env_proxy {
                    builder = builder
                        .no_proxy()
                        .dns_resolver(Arc::new(SsrfGuardedResolver { policy }));
                }
                Some(
                    builder
                        .build()
                        .expect("valid JWKS HTTP client configuration"),
                )
            }
        };
        Self {
            source,
            policy,
            client,
            keys: ArcSwap::from_pointee(HashMap::new()),
            fetched_at: StdMutex::new(None),
            unknown_kids: StdMutex::new(HashMap::new()),
            unknown_kid_cooldown,
            miss_refetch_bucket: StdMutex::new(MissRefetchBucket::new(
                miss_refetch_burst,
                miss_refetch_refill_interval,
            )),
            failure_backoff: StdMutex::new(FailureBackoffState::new(
                initial_failure_backoff,
                max_failure_backoff,
            )),
            ttl,
            max_stale_age: DEFAULT_MAX_STALE_KEY_AGE.max(ttl),
            refresh_lock: Mutex::new(()),
        }
    }

    pub fn with_max_stale_age(mut self, max_stale_age: Duration) -> Self {
        self.max_stale_age = max_stale_age;
        self
    }

    pub async fn get(&self, kid: &str) -> Result<Arc<JwsKey>, JwksError> {
        self.get_with_clock(kid, Instant::now).await
    }

    pub async fn get_at(&self, kid: &str, now: Instant) -> Result<Arc<JwsKey>, JwksError> {
        self.get_with_clock(kid, || now).await
    }

    pub async fn get_with_clock(
        &self,
        kid: &str,
        mut now_fn: impl FnMut() -> Instant,
    ) -> Result<Arc<JwsKey>, JwksError> {
        let check_now = now_fn();
        if self.cache_is_fresh(check_now)
            && let Some(key) = self.cached_key(kid)
        {
            return Ok(key);
        }
        if self.is_unknown_kid_cached(kid, check_now) {
            return Err(JwksError::UnknownKid);
        }

        let _refresh_guard = self.refresh_lock.lock().await;
        let locked_now = now_fn();

        if self.cache_is_fresh(locked_now)
            && let Some(key) = self.cached_key(kid)
        {
            return Ok(key);
        }
        if self.is_unknown_kid_cached(kid, locked_now) {
            return Err(JwksError::UnknownKid);
        }

        let cached_key = self.cached_key(kid);
        if self.refresh_failure_backoff_active(locked_now) {
            return cached_key
                .filter(|_| self.cache_within_stale_limit(locked_now))
                .ok_or(JwksError::RefreshThrottled);
        }

        if cached_key.is_none()
            && self.has_fetched()
            && !self.consume_miss_refetch_token(locked_now)
        {
            return Err(JwksError::UnknownKid);
        }

        let refresh_result = self.refresh_with_clock(&mut now_fn).await;
        let completed_now = now_fn();
        match refresh_result {
            Ok(()) => self.clear_refresh_failure(),
            Err(error) => {
                self.mark_refresh_failure(completed_now);
                return cached_key
                    .filter(|_| self.cache_within_stale_limit(completed_now))
                    .ok_or(error);
            }
        }

        if let Some(key) = self.cached_key(kid) {
            return Ok(key);
        }

        self.mark_unknown_kid(kid, completed_now);
        Err(JwksError::UnknownKid)
    }

    fn cached_key(&self, kid: &str) -> Option<Arc<JwsKey>> {
        self.keys.load().get(kid).cloned()
    }

    fn has_fetched(&self) -> bool {
        self.fetched_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
    }

    fn cache_is_fresh(&self, now: Instant) -> bool {
        self.fetched_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some_and(|fetched_at| now.saturating_duration_since(fetched_at) < self.ttl)
    }

    fn cache_within_stale_limit(&self, now: Instant) -> bool {
        self.fetched_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some_and(|fetched_at| {
                now.saturating_duration_since(fetched_at) < self.max_stale_age
            })
    }

    fn is_unknown_kid_cached(&self, kid: &str, now: Instant) -> bool {
        if self.unknown_kid_cooldown.is_zero() {
            return false;
        }
        let mut unknown = self
            .unknown_kids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(&seen_at) = unknown.get(kid) else {
            return false;
        };
        if now.saturating_duration_since(seen_at) < self.unknown_kid_cooldown {
            return true;
        }
        unknown.remove(kid);
        false
    }

    fn mark_unknown_kid(&self, kid: &str, now: Instant) {
        if self.unknown_kid_cooldown.is_zero() {
            return;
        }
        let mut unknown = self
            .unknown_kids
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let cooldown = self.unknown_kid_cooldown;
        unknown.retain(|_, seen_at| now.saturating_duration_since(*seen_at) < cooldown);
        if !unknown.contains_key(kid)
            && unknown.len() >= MAX_TRACKED_UNKNOWN_KIDS
            && let Some(oldest_kid) = unknown
                .iter()
                .min_by_key(|(_, seen_at)| **seen_at)
                .map(|(k, _)| k.clone())
        {
            unknown.remove(&oldest_kid);
        }
        unknown.insert(kid.to_owned(), now);
    }

    fn consume_miss_refetch_token(&self, now: Instant) -> bool {
        self.miss_refetch_bucket
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .try_consume(now)
    }

    fn refresh_failure_backoff_active(&self, now: Instant) -> bool {
        self.failure_backoff
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_active(now)
    }

    fn mark_refresh_failure(&self, now: Instant) {
        self.failure_backoff
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .record_failure(now);
    }

    fn clear_refresh_failure(&self) {
        self.failure_backoff
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    async fn fetch_bounded_bytes(&self, url: &str) -> Result<Vec<u8>, JwksError> {
        let validated = validate_oidc_url(url, self.policy)?;
        let client = self.client.as_ref().ok_or(JwksError::InvalidDocument)?;
        let mut response = client.get(validated).send().await?;
        if response.status().is_redirection() {
            return Err(JwksError::RedirectDisallowed);
        }
        response = response.error_for_status()?;
        if response
            .content_length()
            .is_some_and(|len| len > MAX_JWKS_BODY_BYTES as u64)
        {
            return Err(JwksError::InvalidDocument);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if body.len().saturating_add(chunk.len()) > MAX_JWKS_BODY_BYTES {
                return Err(JwksError::InvalidDocument);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    async fn refresh_with_clock(
        &self,
        now_fn: &mut impl FnMut() -> Instant,
    ) -> Result<(), JwksError> {
        let keys = match &self.source {
            JwksSource::Inline(raw_json) => {
                parse_jwks_bytes(raw_json.as_bytes()).map_err(|_| JwksError::InvalidDocument)?
            }
            JwksSource::JwksUrl(url) => {
                let body = self.fetch_bounded_bytes(url).await?;
                parse_jwks_bytes(&body).map_err(|_| JwksError::InvalidDocument)?
            }
            JwksSource::OidcDiscovery { issuer_url } => {
                let normalized_issuer = issuer_url.trim_end_matches('/');
                let discovery_url = format!("{normalized_issuer}/.well-known/openid-configuration");
                let discovery_body = self.fetch_bounded_bytes(&discovery_url).await?;
                let discovery: OidcDiscoveryDocument = sonic_rs::from_slice(&discovery_body)
                    .map_err(|_| JwksError::InvalidDocument)?;
                // OIDC Discovery 1.0 §4.3: returned issuer MUST exactly match configured issuer.
                if discovery.issuer != *issuer_url {
                    return Err(JwksError::DiscoveryIssuerMismatch);
                }
                let jwks_body = self.fetch_bounded_bytes(&discovery.jwks_uri).await?;
                parse_jwks_bytes(&jwks_body).map_err(|_| JwksError::InvalidDocument)?
            }
        };

        {
            let mut unknown = self
                .unknown_kids
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            unknown.retain(|kid, _| !keys.contains_key(kid));
        }
        self.keys.store(Arc::new(keys));
        *self
            .fetched_at
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(now_fn());
        Ok(())
    }
}

#[derive(Deserialize)]
struct OidcDiscoveryDocument {
    issuer: String,
    jwks_uri: String,
}

#[derive(Debug, thiserror::Error)]
pub enum JwksError {
    #[error("JWKS request failed: {0}")]
    Request(#[from] reqwest::Error),
    #[error("JWKS or discovery document has no usable signing keys")]
    InvalidDocument,
    #[error("OIDC discovery issuer did not match configured issuer")]
    DiscoveryIssuerMismatch,
    #[error("JWKS or discovery endpoint attempted an HTTP redirect")]
    RedirectDisallowed,
    #[error("JWKS or discovery URL blocked by safety policy: {0}")]
    UnsafeUrl(String),
    #[error("JWKS refresh retry was throttled")]
    RefreshThrottled,
    #[error("JWT key id was not found in JWKS")]
    UnknownKid,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    const TEST_MODULUS: &str = "w63MnzLXxLyjN_x5_44pkBeNkbY5kg88mwirAa7lzgrYjSRy36qTl8c7rXSMxhh9Qns9RDBNMQRRxcmAdv-zsBtSrwehh30yDBog01zPJ_hB3vKYDL8OW6t830A0FNzyEHWLxwNXKMpO5vaVvyWLWGZcIXLnnuY_0g9fAvvjk1LoAF8W15YuoT7LagXSxwUwBErlScqEjeHETG0cTc7r5764EiFDcVn7QpIU2OKN-B_ackbzoFSQzRJ4DgOaMJCRHoDrsq3F3q-LmaFE2oJ2NuLqwM-kYt7k-P2kXiD2J39fH6IHmnY1cRrHIQp6jtFaGImArK_mtGyAbPF2lCS9JQ";
    const TEST_EXPONENT: &str = "AQAB";

    fn valid_jwks_json(kids: &[&str]) -> String {
        let entries: Vec<_> = kids
            .iter()
            .map(|kid| {
                serde_json::json!({
                    "kid": kid,
                    "kty": "RSA",
                    "alg": "RS256",
                    "use": "sig",
                    "n": TEST_MODULUS,
                    "e": TEST_EXPONENT,
                })
            })
            .collect();
        serde_json::json!({ "keys": entries }).to_string()
    }

    async fn spawn_jwks_server<F>(handler: F) -> (String, Arc<AtomicUsize>)
    where
        F: Fn(usize, &str) -> (u16, Vec<(String, String)>, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let hit = hits_clone.fetch_add(1, Ordering::SeqCst) + 1;
                let mut buf = [0_u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let req_path = req_str
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let (status, extra_headers, body) = handler(hit, req_path);
                let mut raw = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n",
                    body.len()
                );
                for (name, value) in extra_headers {
                    raw.push_str(&format!("{name}: {value}\r\n"));
                }
                raw.push_str("\r\n");
                let _ = stream.write_all(raw.as_bytes()).await;
                let _ = stream.write_all(body.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        (format!("http://{addr}"), hits)
    }

    #[tokio::test]
    async fn unknown_kid_uses_per_kid_negative_cache_and_global_miss_bucket() {
        let (base, hits) =
            spawn_jwks_server(|_, _| (200, Vec::new(), valid_jwks_json(&["good"]))).await;
        let cache = JwksCache::with_timings(
            JwksSource::JwksUrl(format!("{base}/certs")),
            JwksFetchPolicy::https_or_loopback_http(),
            Duration::from_secs(3600),
            Duration::from_secs(300),
            3,
            Duration::from_secs(10),
            Duration::from_secs(2),
            Duration::from_secs(30),
        );
        let t0 = Instant::now();

        assert!(cache.get_at("good", t0).await.is_ok());
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        assert!(matches!(
            cache.get_at("miss-1", t0).await,
            Err(JwksError::UnknownKid)
        ));
        assert!(matches!(
            cache.get_at("miss-2", t0).await,
            Err(JwksError::UnknownKid)
        ));
        assert!(matches!(
            cache.get_at("miss-3", t0).await,
            Err(JwksError::UnknownKid)
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 4);

        let after_refill = t0 + Duration::from_secs(15);
        assert!(matches!(
            cache.get_at("miss-1", after_refill).await,
            Err(JwksError::UnknownKid)
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 4);

        assert!(matches!(
            cache.get_at("miss-4", after_refill).await,
            Err(JwksError::UnknownKid)
        ));
        assert!(matches!(
            cache.get_at("miss-5", after_refill).await,
            Err(JwksError::UnknownKid)
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 5);
    }

    #[tokio::test]
    async fn refresh_failure_applies_exponential_backoff_and_preserves_stale_keys() {
        let (base, hits) = spawn_jwks_server(|hit, _| {
            if hit == 1 || hit >= 4 {
                (200, Vec::new(), valid_jwks_json(&["good"]))
            } else {
                (503, Vec::new(), "unavailable".to_owned())
            }
        })
        .await;
        let cache = JwksCache::with_timings(
            JwksSource::JwksUrl(format!("{base}/certs")),
            JwksFetchPolicy::https_or_loopback_http(),
            Duration::from_secs(60),
            Duration::from_secs(300),
            3,
            Duration::from_secs(10),
            Duration::from_secs(2),
            Duration::from_secs(30),
        );
        let t0 = Instant::now();

        assert!(cache.get_at("good", t0).await.is_ok());
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let t1 = t0 + Duration::from_secs(61);
        assert!(cache.get_at("good", t1).await.is_ok());
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        assert!(
            cache
                .get_at("good", t1 + Duration::from_secs(1))
                .await
                .is_ok()
        );
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        let t2 = t1 + Duration::from_secs(2);
        assert!(cache.get_at("good", t2).await.is_ok());
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        assert!(
            cache
                .get_at("good", t2 + Duration::from_secs(3))
                .await
                .is_ok()
        );
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        assert!(
            cache
                .get_at("good", t2 + Duration::from_secs(4))
                .await
                .is_ok()
        );
        assert_eq!(hits.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn jwks_response_exceeding_256_kib_is_rejected() {
        let oversized = "x".repeat(MAX_JWKS_BODY_BYTES + 128);
        let (base, _hits) =
            spawn_jwks_server(move |_, _| (200, Vec::new(), oversized.clone())).await;
        let cache = JwksCache::with_policy(
            format!("{base}/certs"),
            JwksFetchPolicy::https_or_loopback_http(),
        );
        let result = cache.get_at("any", Instant::now()).await;
        assert!(matches!(result, Err(JwksError::InvalidDocument)));
    }

    #[tokio::test]
    async fn redirects_ssrf_and_insecure_http_are_rejected() {
        // Strict policy rejects loopback HTTP by default
        assert!(matches!(
            validate_oidc_url("http://127.0.0.1:8080/certs", JwksFetchPolicy::strict()),
            Err(JwksError::UnsafeUrl(_))
        ));
        // Always rejects remote http:// and cloud metadata / private IPs
        assert!(matches!(
            validate_oidc_url(
                "http://idp.example.com/certs",
                JwksFetchPolicy::https_or_loopback_http()
            ),
            Err(JwksError::UnsafeUrl(_))
        ));
        assert!(matches!(
            validate_oidc_url(
                "https://169.254.169.254/latest",
                JwksFetchPolicy::https_or_loopback_http()
            ),
            Err(JwksError::UnsafeUrl(_))
        ));
        assert!(matches!(
            validate_oidc_url(
                "https://10.0.0.1/certs",
                JwksFetchPolicy::https_or_loopback_http()
            ),
            Err(JwksError::UnsafeUrl(_))
        ));
        assert!(matches!(
            validate_oidc_url(
                "https://192.168.1.10/certs",
                JwksFetchPolicy::https_or_loopback_http()
            ),
            Err(JwksError::UnsafeUrl(_))
        ));
        assert!(matches!(
            validate_oidc_url("https://[::1]/certs", JwksFetchPolicy::strict()),
            Err(JwksError::UnsafeUrl(_))
        ));

        // 302 redirect is never followed
        let (base, hits) = spawn_jwks_server(|_, _| {
            (
                302,
                vec![(
                    "Location".to_owned(),
                    "https://evil.example.com/certs".to_owned(),
                )],
                String::new(),
            )
        })
        .await;
        let cache = JwksCache::with_policy(
            format!("{base}/certs"),
            JwksFetchPolicy::https_or_loopback_http(),
        );
        let err = cache.get_at("good", Instant::now()).await.unwrap_err();
        assert!(matches!(err, JwksError::RedirectDisallowed));
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn oidc_discovery_enforces_exact_issuer_and_resolves_jwks() {
        let (base, hits) = spawn_jwks_server({
            let jwks = valid_jwks_json(&["disc-key"]);
            move |_, req_path| match req_path {
                "/.well-known/openid-configuration" => (
                    200,
                    Vec::new(),
                    serde_json::json!({
                        "issuer": format!("http://{}", "mismatch"),
                        "jwks_uri": "http://127.0.0.1/unreachable"
                    })
                    .to_string(),
                ),
                _ => (200, Vec::new(), jwks.clone()),
            }
        })
        .await;
        let mismatch_cache = JwksCache::with_source_and_policy(
            JwksSource::OidcDiscovery {
                issuer_url: base.clone(),
            },
            JwksFetchPolicy::https_or_loopback_http(),
        );
        assert!(matches!(
            mismatch_cache.get_at("disc-key", Instant::now()).await,
            Err(JwksError::DiscoveryIssuerMismatch)
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Now test matching discovery -> jwks_uri
        let base_cell: Arc<StdMutex<String>> = Arc::new(StdMutex::new(String::new()));
        let base_cell_srv = Arc::clone(&base_cell);
        let (good_base, good_hits) = spawn_jwks_server(move |_, req_path| {
            let issuer = base_cell_srv.lock().unwrap().clone();
            match req_path {
                "/.well-known/openid-configuration" => (
                    200,
                    Vec::new(),
                    serde_json::json!({
                        "issuer": issuer,
                        "jwks_uri": format!("{issuer}/custom/jwks.json"),
                    })
                    .to_string(),
                ),
                "/custom/jwks.json" => (200, Vec::new(), valid_jwks_json(&["disc-key"])),
                _ => (404, Vec::new(), String::new()),
            }
        })
        .await;
        *base_cell.lock().unwrap() = good_base.clone();

        let good_cache = JwksCache::with_source_and_policy(
            JwksSource::OidcDiscovery {
                issuer_url: good_base,
            },
            JwksFetchPolicy::https_or_loopback_http(),
        );
        assert!(good_cache.get_at("disc-key", Instant::now()).await.is_ok());
        assert_eq!(good_hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn inline_jwks_makes_zero_network_calls() {
        let cache = JwksCache::with_source_and_policy(
            JwksSource::Inline(valid_jwks_json(&["inline-key"])),
            JwksFetchPolicy::strict(),
        );
        let key = cache
            .get_at("inline-key", Instant::now())
            .await
            .expect("inline key");
        assert_eq!(key.kid, "inline-key");
    }

    #[tokio::test]
    async fn authoritative_empty_jwks_withdraws_previous_keys() {
        let (base, hits) = spawn_jwks_server(|hit, _| {
            if hit == 1 {
                (200, Vec::new(), valid_jwks_json(&["k1"]))
            } else {
                (200, Vec::new(), r#"{"keys":[]}"#.to_owned())
            }
        })
        .await;
        let cache = JwksCache::with_timings(
            JwksSource::JwksUrl(format!("{base}/certs")),
            JwksFetchPolicy::https_or_loopback_http(),
            Duration::from_secs(30),
            Duration::from_secs(300),
            3,
            Duration::from_secs(10),
            Duration::from_secs(2),
            Duration::from_secs(30),
        );
        let t0 = Instant::now();
        assert!(cache.get_at("k1", t0).await.is_ok());

        // Once TTL expires and the IdP publishes an empty key set, k1 must no longer verify.
        let t1 = t0 + Duration::from_secs(31);
        assert!(matches!(
            cache.get_at("k1", t1).await,
            Err(JwksError::UnknownKid)
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn stale_key_is_rejected_once_max_stale_age_expires() {
        let (base, hits) = spawn_jwks_server(|hit, _| {
            if hit == 1 {
                (200, Vec::new(), valid_jwks_json(&["k1"]))
            } else {
                (503, Vec::new(), "unavailable".to_owned())
            }
        })
        .await;
        let cache = JwksCache::with_timings(
            JwksSource::JwksUrl(format!("{base}/certs")),
            JwksFetchPolicy::https_or_loopback_http(),
            Duration::from_secs(10),
            Duration::from_secs(300),
            3,
            Duration::from_secs(10),
            Duration::from_secs(2),
            Duration::from_secs(30),
        )
        .with_max_stale_age(Duration::from_secs(60));
        let t0 = Instant::now();
        assert!(cache.get_at("k1", t0).await.is_ok());

        // Within max_stale_age (60s), refresh failure serves stale key.
        assert!(
            cache
                .get_at("k1", t0 + Duration::from_secs(20))
                .await
                .is_ok()
        );
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // Past max_stale_age (60s), refresh failure or backoff must not serve stale key.
        assert!(
            cache
                .get_at("k1", t0 + Duration::from_secs(61))
                .await
                .is_err()
        );
        assert!(
            cache
                .get_at("k1", t0 + Duration::from_secs(62))
                .await
                .is_err()
        );
    }

    #[test]
    fn policy_allow_env_proxy_defaults_false_and_can_opt_in() {
        assert!(!JwksFetchPolicy::strict().allow_env_proxy);
        assert!(!JwksFetchPolicy::https_or_loopback_http().allow_env_proxy);
        assert!(
            JwksFetchPolicy::https_or_loopback_http()
                .with_allow_env_proxy(true)
                .allow_env_proxy
        );
    }
}
