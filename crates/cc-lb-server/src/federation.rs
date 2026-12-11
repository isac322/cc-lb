use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cc_lb_aead::AeadService;
use cc_lb_clock::{ClockHandle, unix_secs};
use cc_lb_control::api_keys::builtin_authn::{
    AuthnSuccess, BuiltinAuthError, FederatedAuthContext, federated_subject_id,
    synthetic_federated_key_record,
};
use cc_lb_control::api_keys::principal_view::{PrincipalStatus, PrincipalView};
use cc_lb_oidc::{
    FEDERATED_AUTH_KIND, FederatedAccessClaims, FederatedSigningKeyPair, FederatedTokenError,
    JwksCache, JwksFetchPolicy, JwksSource, MAX_COMPACT_JWT_BYTES, OidcVerificationConfig,
    OidcVerificationError, OidcVerifier, VerifiedOidcClaims,
};
use cc_lb_storage_api::{
    AuditEntry, FederationJitNameSource, FederationMappingMode, FederationMatchClaims,
    FederationRuleRecord, FederationSigningKeyCreate, MAX_FEDERATED_TOKEN_TTL_SECS,
    PrincipalCreate, PrincipalKind, PrincipalStore, SigningKeyStatus, Storage, StorageError,
};
use dashmap::DashMap;
use http::StatusCode;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, SemaphorePermit};
use url::Url;
use uuid::Uuid;

pub const DEFAULT_FEDERATED_TOKEN_ISSUER: &str = "cc-lb";
pub const JWT_BEARER_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
pub const MAX_TOKEN_EXCHANGE_BODY_BYTES: usize = 32 * 1024;
const MAX_PEEK_PAYLOAD_BYTES: usize = 16 * 1024;

const RATE_LIMIT_BURST: f64 = 20.0;
const RATE_LIMIT_REFILL_PER_SEC: f64 = 1.0;
const MAX_TRACKED_RATE_LIMIT_IPS: usize = 4_096;
const STALE_BUCKET_TTL: Duration = Duration::from_secs(120);

const MAX_CONCURRENT_REJECT_SLEEPS: usize = 64;
const DEFAULT_REJECT_DELAY: Duration = Duration::from_millis(50);
const REJECT_AUDIT_BURST: u32 = 10;
const REJECT_AUDIT_REFILL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_CONCURRENT_REJECT_AUDITS: usize = 4;
const REJECT_AUDIT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const SERVING_VIEW_RECONCILE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_JWKS_CACHE_ENTRIES: usize = 256;
const MAX_PROXY_HEADER_CACHE_ENTRIES: usize = 4_096;
const MAX_CONCURRENT_COLD_PROXY_HEADER_AUTHS: usize = 32;
const MAX_INFLIGHT_OUTCOME_AUDITS: usize = 64;
const OUTCOME_AUDIT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

pub type ReconcileCallback =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

pub type ServingViewLoader = Arc<dyn Fn() -> Arc<PrincipalView> + Send + Sync>;

#[cfg(test)]
pub(crate) type AuditHook =
    Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

#[derive(Clone, Debug)]
pub struct FederationServiceConfig {
    pub enabled: bool,
    pub token_issuer: String,
    pub allow_loopback_jwks_http: bool,
}

impl Default for FederationServiceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            token_issuer: DEFAULT_FEDERATED_TOKEN_ISSUER.to_owned(),
            allow_loopback_jwks_http: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TokenExchangeResponse {
    pub access_token: String,
    pub token_type: &'static str,
    pub expires_in: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenExchangeError {
    Disabled,
    RateLimited { retry_after_secs: u64 },
    UnsupportedGrantType,
    PayloadTooLarge(&'static str),
    InvalidRequest(&'static str),
    InvalidGrant(&'static str),
    AccessDenied(&'static str),
    TemporarilyUnavailable(&'static str),
}

impl TokenExchangeError {
    pub fn status_code(&self) -> StatusCode {
        match self {
            Self::Disabled | Self::AccessDenied(_) => StatusCode::FORBIDDEN,
            Self::RateLimited { .. } => StatusCode::TOO_MANY_REQUESTS,
            Self::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UnsupportedGrantType | Self::InvalidRequest(_) | Self::InvalidGrant(_) => {
                StatusCode::BAD_REQUEST
            }
            Self::TemporarilyUnavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    pub fn oauth_error_code(&self) -> &'static str {
        match self {
            Self::Disabled | Self::AccessDenied(_) => "access_denied",
            Self::RateLimited { .. } | Self::TemporarilyUnavailable(_) => "temporarily_unavailable",
            Self::UnsupportedGrantType => "unsupported_grant_type",
            Self::PayloadTooLarge(_) | Self::InvalidRequest(_) => "invalid_request",
            Self::InvalidGrant(_) => "invalid_grant",
        }
    }

    pub fn error_description(&self) -> &'static str {
        match self {
            Self::Disabled => "federated authentication is disabled",
            Self::RateLimited { .. } => "token exchange rate limit exceeded",
            Self::UnsupportedGrantType => {
                "grant_type must be urn:ietf:params:oauth:grant-type:jwt-bearer"
            }
            Self::PayloadTooLarge(msg)
            | Self::InvalidRequest(msg)
            | Self::InvalidGrant(msg)
            | Self::AccessDenied(msg) => msg,
            Self::TemporarilyUnavailable(msg) => msg,
        }
    }

    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            Self::RateLimited { retry_after_secs } => Some(*retry_after_secs),
            Self::TemporarilyUnavailable(_) => Some(1),
            _ => None,
        }
    }

    fn outcome_label(&self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::RateLimited { .. } => "rate_limited",
            Self::UnsupportedGrantType => "unsupported_grant_type",
            Self::PayloadTooLarge(_) => "payload_too_large",
            Self::InvalidRequest(_) => "invalid_request",
            Self::InvalidGrant(_) => "invalid_grant",
            Self::AccessDenied(_) => "access_denied",
            Self::TemporarilyUnavailable(_) => "temporarily_unavailable",
        }
    }
}

pub use cc_lb_runtime_sync::federation_bootstrap::{encrypt_signing_key_pkcs8, signing_key_aad};

pub fn decrypt_signing_key_pkcs8(
    aead: &AeadService,
    kid: &str,
    ciphertext_b64: &str,
) -> Result<FederatedSigningKeyPair, &'static str> {
    let pkcs8 = cc_lb_runtime_sync::federation_bootstrap::decrypt_signing_key_pkcs8_bytes(
        aead,
        kid,
        ciphertext_b64,
    )?;
    FederatedSigningKeyPair::from_pkcs8_bytes(kid.to_owned(), pkcs8.to_vec())
        .map_err(|_| "invalid Ed25519 PKCS8 keypair")
}

struct TokenBucket {
    tokens: f64,
    last_refill: Instant,
    last_seen: Instant,
}

pub struct ExchangeRateLimiter {
    buckets: DashMap<IpAddr, Mutex<TokenBucket>>,
    burst: f64,
    refill_per_sec: f64,
}

impl Default for ExchangeRateLimiter {
    fn default() -> Self {
        Self::new(RATE_LIMIT_BURST, RATE_LIMIT_REFILL_PER_SEC)
    }
}

impl ExchangeRateLimiter {
    pub fn new(burst: f64, refill_per_sec: f64) -> Self {
        Self {
            buckets: DashMap::new(),
            burst,
            refill_per_sec,
        }
    }

    pub fn check_and_consume(&self, peer_ip: Option<IpAddr>) -> Result<(), u64> {
        let key = peer_ip.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let now = Instant::now();
        if !self.buckets.contains_key(&key) && self.buckets.len() >= MAX_TRACKED_RATE_LIMIT_IPS {
            self.buckets.retain(|_, bucket| {
                bucket
                    .try_lock()
                    .is_none_or(|b| now.saturating_duration_since(b.last_seen) < STALE_BUCKET_TTL)
            });
            if self.buckets.len() >= MAX_TRACKED_RATE_LIMIT_IPS {
                let evict_key = self.buckets.iter().next().map(|entry| *entry.key());
                if let Some(evict_key) = evict_key {
                    self.buckets.remove(&evict_key);
                }
            }
        }

        let bucket_ref = self.buckets.entry(key).or_insert_with(|| {
            Mutex::new(TokenBucket {
                tokens: self.burst,
                last_refill: now,
                last_seen: now,
            })
        });
        let mut bucket = bucket_ref.lock();
        let elapsed = now
            .saturating_duration_since(bucket.last_refill)
            .as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.refill_per_sec).min(self.burst);
        bucket.last_refill = now;
        bucket.last_seen = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            Ok(())
        } else {
            let needed = (1.0 - bucket.tokens).max(0.0);
            let wait_secs = (needed / self.refill_per_sec).ceil().max(1.0) as u64;
            Err(wait_secs)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct JwksCacheKey {
    issuer_id: String,
    revision: u64,
    created_at_unix_secs: u64,
    issuer_url: String,
    jwks_uri: Option<String>,
    inline_jwks: Option<String>,
    allow_loopback_http: bool,
}

struct ReconcileFlightGuard<'a> {
    slot: &'a Mutex<Option<tokio::sync::watch::Receiver<bool>>>,
    tx: Option<tokio::sync::watch::Sender<bool>>,
}

impl Drop for ReconcileFlightGuard<'_> {
    fn drop(&mut self) {
        *self.slot.lock() = None;
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(true);
        }
    }
}

struct RejectAuditBucket {
    tokens: u32,
    burst: u32,
    refill_interval: Duration,
    last_refill: Option<Instant>,
}

impl RejectAuditBucket {
    fn new(burst: u32, refill_interval: Duration) -> Self {
        Self {
            tokens: burst,
            burst,
            refill_interval,
            last_refill: None,
        }
    }

    fn try_consume(&mut self, now: Instant) -> bool {
        let last = *self.last_refill.get_or_insert(now);
        if self.refill_interval.is_zero() {
            return true;
        }
        let elapsed = now.saturating_duration_since(last).as_nanos();
        let interval = self.refill_interval.as_nanos();
        let refills = u32::try_from(elapsed / interval).unwrap_or(u32::MAX);
        if refills > 0 {
            self.tokens = self.tokens.saturating_add(refills).min(self.burst);
            let advance = u128::from(refills).saturating_mul(interval);
            self.last_refill =
                Some(last + Duration::from_nanos(u64::try_from(advance).unwrap_or(u64::MAX)));
        }
        if self.tokens == 0 {
            return false;
        }
        self.tokens -= 1;
        true
    }
}

struct ExchangeRejectionGuard {
    sleep_semaphore: Arc<Semaphore>,
    audit_semaphore: Semaphore,
    audit_bucket: Mutex<RejectAuditBucket>,
    suppressed_audit_count: AtomicU64,
    reject_delay: Duration,
}

impl ExchangeRejectionGuard {
    fn new(reject_delay: Duration) -> Self {
        Self {
            sleep_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_REJECT_SLEEPS)),
            audit_semaphore: Semaphore::new(MAX_CONCURRENT_REJECT_AUDITS),
            audit_bucket: Mutex::new(RejectAuditBucket::new(
                REJECT_AUDIT_BURST,
                REJECT_AUDIT_REFILL_INTERVAL,
            )),
            suppressed_audit_count: AtomicU64::new(0),
            reject_delay,
        }
    }

    fn try_acquire_sleep(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.sleep_semaphore).try_acquire_owned().ok()
    }

    fn try_begin_audit(&self, now: Instant) -> Option<ClaimedExchangeRejectAudit<'_>> {
        let permit = self.audit_semaphore.try_acquire().ok()?;
        let allowed = self.audit_bucket.lock().try_consume(now);
        if !allowed {
            return None;
        }
        let suppressed = self.suppressed_audit_count.swap(0, Ordering::AcqRel);
        Some(ClaimedExchangeRejectAudit {
            guard: self,
            _permit: permit,
            suppressed,
            settled: false,
        })
    }

    fn record_suppressed(&self, count: u64) {
        self.restore_unflushed_suppressed(0, count);
    }

    fn restore_unflushed_suppressed(&self, prior_suppressed: u64, newly_failed: u64) {
        let total_restore = prior_suppressed.saturating_add(newly_failed);
        if total_restore > 0 {
            self.suppressed_audit_count
                .fetch_add(total_restore, Ordering::Relaxed);
        }
        if newly_failed > 0 {
            metrics::counter!("cclb_federation_exchange_audit_suppressed_total")
                .increment(newly_failed);
        }
    }
}

struct ClaimedExchangeRejectAudit<'a> {
    guard: &'a ExchangeRejectionGuard,
    _permit: SemaphorePermit<'a>,
    suppressed: u64,
    settled: bool,
}

impl ClaimedExchangeRejectAudit<'_> {
    fn suppressed(&self) -> u64 {
        self.suppressed
    }

    fn settle(mut self) {
        self.settled = true;
    }
}

impl Drop for ClaimedExchangeRejectAudit<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.guard.restore_unflushed_suppressed(self.suppressed, 1);
        }
    }
}

pub struct CachedProxyHeaderAuth {
    principal_id: String,
    principal_kind: PrincipalKind,
    rule_id: String,
    authority: String,
    ext_sub: String,
    iat: u64,
    exp: u64,
    kid: String,
    jti: String,
    federation_fingerprint: u64,
}

impl CachedProxyHeaderAuth {
    fn to_authn_success(&self) -> AuthnSuccess {
        let synthetic_key_id = federated_subject_id(&self.principal_id);
        let record = synthetic_federated_key_record(
            &synthetic_key_id,
            format!("federated:{}", self.rule_id),
            self.iat,
            Some(self.exp),
        );
        AuthnSuccess {
            principal_id: self.principal_id.clone(),
            key_id: synthetic_key_id,
            record,
            last_4: "jwt".to_owned(),
            api_key: None,
            federation: Some(FederatedAuthContext {
                kid: self.kid.clone(),
                jti: self.jti.clone(),
                rule_id: self.rule_id.clone(),
                authority: self.authority.clone(),
                ext_sub: self.ext_sub.clone(),
                exp: self.exp,
                principal_kind: self.principal_kind,
            }),
            strip_proxy_headers: Arc::from([]),
        }
    }
}

pub struct FederationService {
    storage: Arc<dyn Storage>,
    aead: Arc<AeadService>,
    clock: ClockHandle,
    config: RwLock<FederationServiceConfig>,
    jwks_caches: DashMap<JwksCacheKey, (Arc<JwksCache>, AtomicU64)>,
    jwks_cache_access_seq: AtomicU64,
    proxy_header_cache: DashMap<[u8; 32], CachedProxyHeaderAuth>,
    proxy_header_cache_write_lock: parking_lot::Mutex<()>,
    cold_proxy_header_sem: Arc<tokio::sync::Semaphore>,
    active_signing_key: RwLock<Option<Arc<FederatedSigningKeyPair>>>,
    rate_limiter: ExchangeRateLimiter,
    rejection_guard: ExchangeRejectionGuard,
    reconcile_trigger: Option<ReconcileCallback>,
    serving_view_loader: Option<ServingViewLoader>,
    reconcile_inflight: Mutex<Option<tokio::sync::watch::Receiver<bool>>>,
    outcome_audit_semaphore: Arc<Semaphore>,
    outcome_audits_closed: AtomicBool,
    #[cfg(test)]
    outcome_audits_dropped_shutting_down: AtomicU64,
    #[cfg(test)]
    audit_hook: Option<AuditHook>,
}

impl FederationService {
    pub fn new(
        storage: Arc<dyn Storage>,
        aead: Arc<AeadService>,
        clock: ClockHandle,
        config: FederationServiceConfig,
        reconcile_trigger: Option<ReconcileCallback>,
    ) -> Self {
        Self {
            storage,
            aead,
            clock,
            config: RwLock::new(config),
            jwks_caches: DashMap::new(),
            jwks_cache_access_seq: AtomicU64::new(0),
            proxy_header_cache: DashMap::new(),
            proxy_header_cache_write_lock: parking_lot::Mutex::new(()),
            cold_proxy_header_sem: Arc::new(tokio::sync::Semaphore::new(
                MAX_CONCURRENT_COLD_PROXY_HEADER_AUTHS,
            )),
            active_signing_key: RwLock::new(None),
            rate_limiter: ExchangeRateLimiter::default(),
            rejection_guard: ExchangeRejectionGuard::new(DEFAULT_REJECT_DELAY),
            reconcile_trigger,
            serving_view_loader: None,
            reconcile_inflight: Mutex::new(None),
            outcome_audit_semaphore: Arc::new(Semaphore::new(MAX_INFLIGHT_OUTCOME_AUDITS)),
            outcome_audits_closed: AtomicBool::new(false),
            #[cfg(test)]
            outcome_audits_dropped_shutting_down: AtomicU64::new(0),
            #[cfg(test)]
            audit_hook: None,
        }
    }

    pub fn with_serving_view_loader(mut self, loader: ServingViewLoader) -> Self {
        self.serving_view_loader = Some(loader);
        self
    }

    #[cfg(test)]
    pub(crate) fn with_reject_delay(mut self, reject_delay: Duration) -> Self {
        self.rejection_guard.reject_delay = reject_delay;
        self
    }

    #[cfg(test)]
    pub(crate) fn with_audit_hook(mut self, hook: AuditHook) -> Self {
        self.audit_hook = Some(hook);
        self
    }

    pub fn update_config(&self, config: FederationServiceConfig) {
        let mut guard = self.config.write();
        if !config.enabled {
            self.proxy_header_cache.clear();
        }
        if guard.allow_loopback_jwks_http != config.allow_loopback_jwks_http {
            self.jwks_caches.clear();
        }
        *guard = config;
    }

    pub async fn authenticate_proxy_header(
        &self,
        header_name: &str,
        token: &str,
        federation_fingerprint: u64,
    ) -> Result<AuthnSuccess, BuiltinAuthError> {
        let config = self.config.read().clone();
        if !config.enabled {
            return Err(BuiltinAuthError::InvalidFormat);
        }
        if token.len() > MAX_COMPACT_JWT_BYTES {
            return Err(BuiltinAuthError::InvalidFormat);
        }
        let now = unix_secs(self.clock.now());
        let cache_key: [u8; 32] = {
            let mut hasher = Sha256::new();
            hasher.update(b"proxy-hdr\0");
            hasher.update(header_name.as_bytes());
            hasher.update(b"\0");
            hasher.update(token.as_bytes());
            hasher.finalize().into()
        };

        if let Some(cached) = self.proxy_header_cache.get(&cache_key)
            && cached.federation_fingerprint == federation_fingerprint
            && now < cached.exp
        {
            if let Some(loader) = self.serving_view_loader.as_ref() {
                match loader().principal_status(&cached.principal_id) {
                    PrincipalStatus::Active => return Ok(cached.to_authn_success()),
                    PrincipalStatus::Disabled => return Err(BuiltinAuthError::PrincipalDisabled),
                    PrincipalStatus::Missing => {}
                }
            } else {
                return Ok(cached.to_authn_success());
            }
        }

        let _cold_permit = self
            .cold_proxy_header_sem
            .try_acquire()
            .map_err(|_| BuiltinAuthError::Unavailable)?;

        let evaluated_fp = self
            .serving_view_loader
            .as_ref()
            .map_or(federation_fingerprint, |loader| {
                loader().federation_fingerprint()
            });

        let unverified_iss = peek_unverified_issuer(token).map_err(map_exchange_err_to_authn)?;
        let issuer = match self
            .storage
            .get_federation_issuer_by_url(&unverified_iss)
            .await
        {
            Ok(Some(issuer))
                if issuer.enabled && issuer.proxy_header.as_deref() == Some(header_name) =>
            {
                issuer
            }
            Ok(_) => return Err(BuiltinAuthError::SignatureMismatch),
            Err(err) => {
                tracing::warn!(%err, "failed to load federation issuer for proxy header auth");
                return Err(BuiltinAuthError::Unavailable);
            }
        };

        let jwks = self.jwks_cache_for_issuer(&issuer, config.allow_loopback_jwks_http);
        let verifier = OidcVerifier::new(
            OidcVerificationConfig::new(issuer.issuer_url.clone(), issuer.audiences.clone())
                .with_fallback_subject_claim(issuer.fallback_subject_claim.clone()),
            jwks,
        );
        let clock = Arc::clone(&self.clock);
        let claims = match verifier
            .verify_with_clock(token, || Some(unix_secs(clock.now())))
            .await
        {
            Ok(claims) => claims,
            Err(OidcVerificationError::InvalidToken) => {
                return Err(BuiltinAuthError::SignatureMismatch);
            }
            Err(OidcVerificationError::JwksUnavailable) => {
                return Err(BuiltinAuthError::Unavailable);
            }
        };

        let rules = self
            .storage
            .list_federation_rules(Some(&issuer.id))
            .await
            .map_err(|err| {
                tracing::warn!(%err, issuer_id = %issuer.id, "failed to list federation rules");
                BuiltinAuthError::Unavailable
            })?;
        let matched_rule = match select_matching_rule_with_hint(&rules, &claims, None) {
            RuleSelection::Selected(rule) => rule,
            RuleSelection::NoMatch => return Err(BuiltinAuthError::AccessDenied),
            RuleSelection::Ambiguous { candidate_ids } => {
                tracing::debug!(?candidate_ids, "ambiguous proxy federation rules");
                return Err(BuiltinAuthError::AccessDenied);
            }
        };

        let issuer_id = issuer.id.clone();
        let issuer_rev = issuer.revision;
        let rule_id = matched_rule.id.clone();
        let rule_rev = matched_rule.revision;

        if self
            .serving_view_loader
            .as_ref()
            .is_some_and(|loader| loader().federation_fingerprint() != evaluated_fp)
        {
            return Err(BuiltinAuthError::Unavailable);
        }

        let resolve_now = unix_secs(self.clock.now());
        let (principal, created_new_principal) = self
            .resolve_principal(&issuer.issuer_url, matched_rule, &claims, resolve_now)
            .await
            .map_err(map_exchange_err_to_authn)?;
        let principal_id_str = principal.id.to_string();

        if self.serving_view_loader.is_some() {
            self.ensure_serving_view_ready_with_kid(&principal_id_str, None)
                .await
                .map_err(map_exchange_err_to_authn)?;
        } else if created_new_principal && let Some(trigger) = self.reconcile_trigger.as_ref() {
            trigger().await;
        }

        // Verify the issuer & rule were not modified/disabled while awaiting principal resolution or
        // DynamicView reconciliation, and bind the cache entry to the exact evaluated fingerprint.
        let post_eval_fp = self
            .serving_view_loader
            .as_ref()
            .map_or(federation_fingerprint, |loader| {
                loader().federation_fingerprint()
            });
        let evaluated_unchanged = post_eval_fp == evaluated_fp;
        if !evaluated_unchanged {
            let current_issuer = self
                .storage
                .get_federation_issuer(&issuer_id)
                .await
                .map_err(|_| BuiltinAuthError::Unavailable)?;
            let Some(current_issuer) = current_issuer else {
                return Err(BuiltinAuthError::SignatureMismatch);
            };
            if !current_issuer.enabled
                || current_issuer.proxy_header.as_deref() != Some(header_name)
                || current_issuer.revision != issuer_rev
            {
                return Err(BuiltinAuthError::SignatureMismatch);
            }
            let current_rule = self
                .storage
                .get_federation_rule(&rule_id)
                .await
                .map_err(|_| BuiltinAuthError::Unavailable)?;
            let Some(current_rule) = current_rule else {
                return Err(BuiltinAuthError::AccessDenied);
            };
            if !current_rule.enabled || current_rule.revision != rule_rev {
                return Err(BuiltinAuthError::AccessDenied);
            }
        }

        let cached_entry = CachedProxyHeaderAuth {
            principal_id: principal_id_str,
            principal_kind: principal.kind,
            rule_id,
            authority: issuer.issuer_url,
            ext_sub: claims.sub,
            iat: claims.iat.unwrap_or(resolve_now),
            exp: claims.exp,
            kid: format!("hdr:{header_name}"),
            jti: format!(
                "hdr:{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                cache_key[0], cache_key[1], cache_key[2], cache_key[3], cache_key[4], cache_key[5]
            ),
            federation_fingerprint: evaluated_fp,
        };
        let authn_success = cached_entry.to_authn_success();
        if evaluated_unchanged {
            self.insert_proxy_header_cache(cache_key, cached_entry, resolve_now, evaluated_fp);
        }
        Ok(authn_success)
    }

    fn insert_proxy_header_cache(
        &self,
        key: [u8; 32],
        entry: CachedProxyHeaderAuth,
        now: u64,
        live_fp: u64,
    ) {
        let _guard = self.proxy_header_cache_write_lock.lock();
        if self.proxy_header_cache.len() >= MAX_PROXY_HEADER_CACHE_ENTRIES {
            self.proxy_header_cache
                .retain(|_, v| v.federation_fingerprint == live_fp && v.exp > now);
            while self.proxy_header_cache.len() >= MAX_PROXY_HEADER_CACHE_ENTRIES {
                let Some(evict_key) = self.proxy_header_cache.iter().next().map(|e| *e.key())
                else {
                    break;
                };
                self.proxy_header_cache.remove(&evict_key);
            }
        }
        self.proxy_header_cache.insert(key, entry);
    }

    pub async fn admit_exchange(&self, peer_ip: Option<IpAddr>) -> Result<(), TokenExchangeError> {
        let config = self.config.read().clone();
        if !config.enabled {
            return Err(self
                .record_failure_and_audit(TokenExchangeError::Disabled, None, None, None, None)
                .await);
        }

        if let Err(retry_after_secs) = self.rate_limiter.check_and_consume(peer_ip) {
            return Err(self
                .record_failure_and_audit(
                    TokenExchangeError::RateLimited { retry_after_secs },
                    None,
                    None,
                    None,
                    None,
                )
                .await);
        }

        Ok(())
    }

    pub async fn exchange_jwt_bearer(
        &self,
        grant_type: &str,
        assertion: &str,
        issuer_hint: Option<&str>,
        rule_id_hint: Option<&str>,
        peer_ip: Option<IpAddr>,
    ) -> Result<TokenExchangeResponse, TokenExchangeError> {
        self.admit_exchange(peer_ip).await?;
        self.exchange_jwt_bearer_admitted(grant_type, assertion, issuer_hint, rule_id_hint)
            .await
    }

    pub async fn exchange_jwt_bearer_admitted(
        &self,
        grant_type: &str,
        assertion: &str,
        issuer_hint: Option<&str>,
        rule_id_hint: Option<&str>,
    ) -> Result<TokenExchangeResponse, TokenExchangeError> {
        let config = self.config.read().clone();
        if !config.enabled {
            return Err(self
                .record_failure_and_audit(TokenExchangeError::Disabled, None, None, None, None)
                .await);
        }

        if grant_type != JWT_BEARER_GRANT_TYPE {
            return Err(self
                .record_failure_and_audit(
                    TokenExchangeError::UnsupportedGrantType,
                    None,
                    None,
                    None,
                    None,
                )
                .await);
        }

        if assertion.trim().is_empty() || assertion.len() > MAX_COMPACT_JWT_BYTES {
            return Err(self
                .record_failure_and_audit(
                    TokenExchangeError::InvalidRequest("invalid assertion size or format"),
                    None,
                    None,
                    None,
                    None,
                )
                .await);
        }

        let unverified_iss = match peek_unverified_issuer(assertion) {
            Ok(iss) => iss,
            Err(err) => {
                return Err(self
                    .record_failure_and_audit(err, None, None, None, None)
                    .await);
            }
        };
        if let Some(hint) = issuer_hint
            && hint != unverified_iss
        {
            return Err(self
                .record_failure_and_audit(
                    TokenExchangeError::InvalidGrant("issuer hint does not match assertion iss"),
                    Some(&unverified_iss),
                    None,
                    None,
                    None,
                )
                .await);
        }

        let issuer = match self
            .storage
            .get_federation_issuer_by_url(&unverified_iss)
            .await
        {
            Ok(Some(issuer)) if issuer.enabled => issuer,
            Ok(_) => {
                return Err(self
                    .record_failure_and_audit(
                        TokenExchangeError::InvalidGrant("invalid OIDC assertion"),
                        Some(&unverified_iss),
                        None,
                        None,
                        None,
                    )
                    .await);
            }
            Err(err) => {
                tracing::warn!(%err, "failed to load federation issuer");
                return Err(self
                    .record_failure_and_audit(
                        TokenExchangeError::TemporarilyUnavailable(
                            "federation storage unavailable",
                        ),
                        Some(&unverified_iss),
                        None,
                        None,
                        None,
                    )
                    .await);
            }
        };

        let cache = self.jwks_cache_for_issuer(&issuer, config.allow_loopback_jwks_http);

        let verifier = OidcVerifier::new(
            OidcVerificationConfig::new(issuer.issuer_url.clone(), issuer.audiences.clone())
                .with_fallback_subject_claim(issuer.fallback_subject_claim.clone()),
            cache,
        );
        let clock = Arc::clone(&self.clock);
        let claims = match verifier
            .verify_with_clock(assertion, || Some(unix_secs(clock.now())))
            .await
        {
            Ok(claims) => claims,
            Err(OidcVerificationError::InvalidToken) => {
                return Err(self
                    .record_failure_and_audit(
                        TokenExchangeError::InvalidGrant("invalid OIDC assertion"),
                        Some(&issuer.issuer_url),
                        Some(&issuer.id),
                        None,
                        None,
                    )
                    .await);
            }
            Err(OidcVerificationError::JwksUnavailable) => {
                return Err(self
                    .record_failure_and_audit(
                        TokenExchangeError::TemporarilyUnavailable("issuer JWKS unavailable"),
                        Some(&issuer.issuer_url),
                        Some(&issuer.id),
                        None,
                        None,
                    )
                    .await);
            }
        };

        let rules = match self.storage.list_federation_rules(Some(&issuer.id)).await {
            Ok(rules) => rules,
            Err(err) => {
                tracing::warn!(%err, issuer_id = %issuer.id, "failed to list federation rules");
                return Err(self
                    .record_failure_and_audit(
                        TokenExchangeError::TemporarilyUnavailable(
                            "federation storage unavailable",
                        ),
                        Some(&issuer.issuer_url),
                        Some(&issuer.id),
                        Some(&claims.sub),
                        claims.email.as_deref(),
                    )
                    .await);
            }
        };

        let matched_rule = match select_matching_rule_with_hint(&rules, &claims, rule_id_hint) {
            RuleSelection::Selected(rule) => rule,
            rejected => {
                let candidate_ids = match &rejected {
                    RuleSelection::Ambiguous { candidate_ids } => candidate_ids.as_slice(),
                    _ => &[],
                };
                return Err(self
                    .record_exchange_rejection(
                        None,
                        TokenExchangeError::AccessDenied(
                            "no federation rule matched assertion claims",
                        ),
                        Some(&issuer.issuer_url),
                        Some(&issuer.id),
                        None,
                        Some(&claims.sub),
                        claims.email.as_deref(),
                        candidate_ids,
                    )
                    .await);
            }
        };

        let resolve_now = unix_secs(self.clock.now());
        let (principal, created_new_principal) = match self
            .resolve_principal(&issuer.issuer_url, matched_rule, &claims, resolve_now)
            .await
        {
            Ok(resolved) => resolved,
            Err(err) => {
                return Err(self
                    .record_failure_and_audit_with_rule(
                        err,
                        Some(&issuer.issuer_url),
                        Some(&issuer.id),
                        Some(&matched_rule.id),
                        Some(&claims.sub),
                        claims.email.as_deref(),
                    )
                    .await);
            }
        };

        let (signing_key, created_new_key) = match self.ensure_active_signing_key(resolve_now).await
        {
            Ok(key) => key,
            Err(err) => {
                return Err(self
                    .record_failure_and_audit_with_rule(
                        err,
                        Some(&issuer.issuer_url),
                        Some(&issuer.id),
                        Some(&matched_rule.id),
                        Some(&claims.sub),
                        claims.email.as_deref(),
                    )
                    .await);
            }
        };

        let principal_id_str = principal.id.to_string();
        if self.serving_view_loader.is_some() {
            if let Err(err) = self
                .ensure_serving_view_ready(&principal_id_str, signing_key.kid())
                .await
            {
                return Err(self
                    .record_failure_and_audit_with_rule(
                        err,
                        Some(&issuer.issuer_url),
                        Some(&issuer.id),
                        Some(&matched_rule.id),
                        Some(&claims.sub),
                        claims.email.as_deref(),
                    )
                    .await);
            }
        } else if (created_new_principal || created_new_key)
            && let Some(trigger) = self.reconcile_trigger.as_ref()
        {
            trigger().await;
        }

        let sign_now = unix_secs(self.clock.now());
        if claims.exp <= sign_now {
            return Err(self
                .record_failure_and_audit_with_rule(
                    TokenExchangeError::InvalidGrant("OIDC assertion expired"),
                    Some(&issuer.issuer_url),
                    Some(&issuer.id),
                    Some(&matched_rule.id),
                    Some(&claims.sub),
                    claims.email.as_deref(),
                )
                .await);
        }
        let idp_remaining_secs = claims.exp - sign_now;
        let ttl_secs = matched_rule
            .token_ttl_secs
            .min(idp_remaining_secs)
            .clamp(1, MAX_FEDERATED_TOKEN_TTL_SECS);
        let jti = Uuid::now_v7().to_string();
        let exp = sign_now.saturating_add(ttl_secs);
        let access_claims = FederatedAccessClaims {
            iss: config.token_issuer,
            sub: principal_id_str.clone(),
            jti: jti.clone(),
            iat: sign_now,
            exp,
            auth_kind: FEDERATED_AUTH_KIND.to_owned(),
            rule_id: matched_rule.id.clone(),
            authority: issuer.issuer_url.clone(),
            ext_sub: claims.sub.clone(),
        };
        let access_token = match signing_key.sign(&access_claims) {
            Ok(token) => token,
            Err(FederatedTokenError::SigningFailed | _) => {
                return Err(self
                    .record_failure_and_audit_with_rule(
                        TokenExchangeError::TemporarilyUnavailable("token signing failed"),
                        Some(&issuer.issuer_url),
                        Some(&issuer.id),
                        Some(&matched_rule.id),
                        Some(&claims.sub),
                        claims.email.as_deref(),
                    )
                    .await);
            }
        };

        let exchange_request_id = Uuid::now_v7().to_string();
        let prep_now = unix_secs(self.clock.now());
        if exp <= prep_now {
            return Err(self
                .record_failure_and_audit_with_request_id(
                    Some(&exchange_request_id),
                    TokenExchangeError::InvalidGrant("OIDC assertion expired"),
                    Some(&issuer.issuer_url),
                    Some(&issuer.id),
                    Some(&matched_rule.id),
                    Some(&claims.sub),
                    claims.email.as_deref(),
                )
                .await);
        }

        // Persist preparation first, then perform the final expiry check before recording the definitive outcome.
        self.append_exchange_audit(
            &exchange_request_id,
            "federation_token_exchange_prepared",
            prep_now,
            &principal_id_str,
            &issuer.issuer_url,
            &claims.sub,
            claims.email.as_deref(),
            StatusCode::PROCESSING,
            json!({
                "issuer_id": issuer.id,
                "rule_id": matched_rule.id,
                "mapping_mode": matched_rule.mapping_mode,
                "jit_created": created_new_principal,
                "kid": signing_key.kid(),
                "jti": jti,
                "outcome": "prepared",
            }),
        )
        .await;

        let response_now = unix_secs(self.clock.now());
        if exp <= response_now {
            return Err(self
                .record_failure_and_audit_with_request_id(
                    Some(&exchange_request_id),
                    TokenExchangeError::InvalidGrant("OIDC assertion expired"),
                    Some(&issuer.issuer_url),
                    Some(&issuer.id),
                    Some(&matched_rule.id),
                    Some(&claims.sub),
                    claims.email.as_deref(),
                )
                .await);
        }
        let expires_in = exp - response_now;

        let outcome_entry = Self::build_exchange_audit_entry(
            &exchange_request_id,
            "federation_token_exchange",
            response_now,
            &principal_id_str,
            &issuer.issuer_url,
            &claims.sub,
            claims.email.as_deref(),
            StatusCode::OK,
            json!({
                "issuer_id": issuer.id,
                "rule_id": matched_rule.id,
                "mapping_mode": matched_rule.mapping_mode,
                "jit_created": created_new_principal,
                "kid": signing_key.kid(),
                "jti": jti,
                "expires_in": expires_in,
                "outcome": "issued",
            }),
        );
        self.enqueue_exchange_audit(outcome_entry);
        metrics::counter!("cclb_federation_exchange_total", "outcome" => "issued").increment(1);

        Ok(TokenExchangeResponse {
            access_token,
            token_type: "Bearer",
            expires_in,
        })
    }

    async fn ensure_serving_view_ready(
        &self,
        principal_id: &str,
        kid: &str,
    ) -> Result<(), TokenExchangeError> {
        self.ensure_serving_view_ready_with_kid(principal_id, Some(kid))
            .await
    }

    async fn ensure_serving_view_ready_with_kid(
        &self,
        principal_id: &str,
        required_kid: Option<&str>,
    ) -> Result<(), TokenExchangeError> {
        let Some(loader) = self.serving_view_loader.as_ref() else {
            return Ok(());
        };
        match inspect_serving_view(&loader(), principal_id, required_kid) {
            ServingViewState::Ready => return Ok(()),
            ServingViewState::PrincipalDisabled => {
                return Err(TokenExchangeError::AccessDenied(
                    "federated principal is disabled",
                ));
            }
            ServingViewState::NotReady => {}
        }

        let deadline = tokio::time::Instant::now() + SERVING_VIEW_RECONCILE_TIMEOUT;
        enum Role<'a> {
            Leader(ReconcileFlightGuard<'a>),
            Waiter(tokio::sync::watch::Receiver<bool>),
        }

        let role = {
            let mut slot = self.reconcile_inflight.lock();
            match inspect_serving_view(&loader(), principal_id, required_kid) {
                ServingViewState::Ready => return Ok(()),
                ServingViewState::PrincipalDisabled => {
                    return Err(TokenExchangeError::AccessDenied(
                        "federated principal is disabled",
                    ));
                }
                ServingViewState::NotReady => {}
            }
            if let Some(existing_rx) = slot.as_ref() {
                Role::Waiter(existing_rx.clone())
            } else {
                let (tx, rx) = tokio::sync::watch::channel(false);
                *slot = Some(rx);
                Role::Leader(ReconcileFlightGuard {
                    slot: &self.reconcile_inflight,
                    tx: Some(tx),
                })
            }
        };

        match role {
            Role::Leader(flight_guard) => {
                if let Some(trigger) = self.reconcile_trigger.as_ref() {
                    let _ = tokio::time::timeout_at(deadline, trigger()).await;
                }
                drop(flight_guard);
            }
            Role::Waiter(mut rx) => {
                let _ = tokio::time::timeout_at(deadline, async move {
                    let _ = rx.wait_for(|&done| done).await;
                })
                .await;
            }
        }

        match inspect_serving_view(&loader(), principal_id, required_kid) {
            ServingViewState::Ready => Ok(()),
            ServingViewState::PrincipalDisabled => Err(TokenExchangeError::AccessDenied(
                "federated principal is disabled",
            )),
            ServingViewState::NotReady => Err(TokenExchangeError::TemporarilyUnavailable(
                "federation state not yet active in serving view",
            )),
        }
    }

    pub async fn record_rejected_request(&self, err: TokenExchangeError) -> TokenExchangeError {
        self.record_failure_and_audit(err, None, None, None, None)
            .await
    }

    async fn record_failure_and_audit(
        &self,
        err: TokenExchangeError,
        issuer_url: Option<&str>,
        issuer_id: Option<&str>,
        ext_sub: Option<&str>,
        email: Option<&str>,
    ) -> TokenExchangeError {
        self.record_failure_and_audit_with_rule(err, issuer_url, issuer_id, None, ext_sub, email)
            .await
    }

    async fn record_failure_and_audit_with_rule(
        &self,
        err: TokenExchangeError,
        issuer_url: Option<&str>,
        issuer_id: Option<&str>,
        rule_id: Option<&str>,
        ext_sub: Option<&str>,
        email: Option<&str>,
    ) -> TokenExchangeError {
        self.record_failure_and_audit_with_request_id(
            None, err, issuer_url, issuer_id, rule_id, ext_sub, email,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_failure_and_audit_with_request_id(
        &self,
        request_id: Option<&str>,
        err: TokenExchangeError,
        issuer_url: Option<&str>,
        issuer_id: Option<&str>,
        rule_id: Option<&str>,
        ext_sub: Option<&str>,
        email: Option<&str>,
    ) -> TokenExchangeError {
        self.record_exchange_rejection(
            request_id,
            err,
            issuer_url,
            issuer_id,
            rule_id,
            ext_sub,
            email,
            &[],
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_exchange_rejection(
        &self,
        request_id: Option<&str>,
        err: TokenExchangeError,
        issuer_url: Option<&str>,
        issuer_id: Option<&str>,
        rule_id: Option<&str>,
        ext_sub: Option<&str>,
        email: Option<&str>,
        candidate_ids: &[&str],
    ) -> TokenExchangeError {
        let outcome = if candidate_ids.is_empty() {
            err.outcome_label()
        } else {
            "ambiguous_rule"
        };
        metrics::counter!(
            "cclb_federation_exchange_total",
            "outcome" => outcome,
        )
        .increment(1);
        tracing::debug!(
            outcome,
            issuer_url = issuer_url.unwrap_or(""),
            issuer_id = issuer_id.unwrap_or(""),
            "federation token exchange rejected"
        );

        let should_delay = matches!(
            err,
            TokenExchangeError::Disabled
                | TokenExchangeError::UnsupportedGrantType
                | TokenExchangeError::PayloadTooLarge(_)
                | TokenExchangeError::InvalidRequest(_)
                | TokenExchangeError::InvalidGrant(_)
                | TokenExchangeError::AccessDenied(_)
        );
        if should_delay
            && !self.rejection_guard.reject_delay.is_zero()
            && let Some(_sleep_permit) = self.rejection_guard.try_acquire_sleep()
        {
            tokio::time::sleep(self.rejection_guard.reject_delay).await;
        }

        if let Some(claimed) = self.rejection_guard.try_begin_audit(Instant::now()) {
            let suppressed = claimed.suppressed();
            let mut payload = json!({
                "outcome": outcome,
            });
            if let Some(issuer_id) = issuer_id {
                payload["issuer_id"] = Value::String(issuer_id.to_owned());
            }
            if let Some(rule_id) = rule_id {
                payload["rule_id"] = Value::String(rule_id.to_owned());
            }
            if !candidate_ids.is_empty() {
                payload["candidate_rule_ids"] = json!(candidate_ids);
            }
            if suppressed > 0 {
                payload["suppressed_count"] = Value::from(suppressed);
            }
            let ts = unix_secs(self.clock.now());
            let entry = AuditEntry {
                ts,
                request_id: request_id
                    .map(str::to_owned)
                    .unwrap_or_else(|| Uuid::now_v7().to_string()),
                principal_id: String::new(),
                route: "/v1/oauth/token".to_owned(),
                upstream: "federation".to_owned(),
                status: err.status_code().as_u16(),
                input_tokens: Some(0),
                output_tokens: Some(0),
                duration_ms: 0,
                api_key_id: None,
                admin_action: Some("federation_token_exchange_denied".to_owned()),
                actor: email
                    .or(ext_sub)
                    .map(str::to_owned)
                    .or_else(|| issuer_url.map(str::to_owned)),
                actor_authority: issuer_url.map(str::to_owned),
                actor_subject: ext_sub.map(str::to_owned),
                actor_kind: Some("federated_oidc".to_owned()),
                actor_email: email.map(str::to_owned),
                payload: Some(payload),
                ..Default::default()
            };
            match tokio::time::timeout(
                REJECT_AUDIT_WRITE_TIMEOUT,
                self.storage.append_audit(&entry),
            )
            .await
            {
                Ok(Ok(())) => claimed.settle(),
                Ok(Err(audit_err)) => {
                    tracing::warn!(%audit_err, "failed to record federation denial audit");
                    drop(claimed);
                }
                Err(_) => {
                    tracing::warn!("timed out writing federation denial audit");
                    drop(claimed);
                }
            }
        } else {
            self.rejection_guard.record_suppressed(1);
        }

        err
    }

    fn jwks_cache_for_issuer(
        &self,
        issuer: &cc_lb_storage_api::FederationIssuerRecord,
        allow_loopback_http: bool,
    ) -> Arc<JwksCache> {
        let key = JwksCacheKey {
            issuer_id: issuer.id.clone(),
            revision: issuer.revision,
            created_at_unix_secs: issuer.created_at_unix_secs,
            issuer_url: issuer.issuer_url.clone(),
            jwks_uri: issuer.jwks_uri.clone(),
            inline_jwks: issuer.inline_jwks.clone(),
            allow_loopback_http,
        };
        let seq = self.jwks_cache_access_seq.fetch_add(1, Ordering::Relaxed);
        let cache = {
            let entry = self.jwks_caches.entry(key.clone()).or_insert_with(|| {
                let source = if let Some(inline) = issuer
                    .inline_jwks
                    .as_deref()
                    .filter(|raw| !raw.trim().is_empty())
                {
                    JwksSource::Inline(inline.to_owned())
                } else if let Some(jwks_uri) = issuer
                    .jwks_uri
                    .as_deref()
                    .filter(|raw| !raw.trim().is_empty())
                {
                    JwksSource::JwksUrl(jwks_uri.to_owned())
                } else {
                    JwksSource::OidcDiscovery {
                        issuer_url: issuer.issuer_url.clone(),
                    }
                };

                let policy = if allow_loopback_http && is_loopback_jwks_source(&source) {
                    JwksFetchPolicy::https_or_loopback_http()
                } else {
                    JwksFetchPolicy::strict()
                };
                (
                    Arc::new(JwksCache::with_source_and_policy(source, policy)),
                    AtomicU64::new(seq),
                )
            });
            entry.value().1.store(seq, Ordering::Relaxed);
            Arc::clone(&entry.value().0)
        };
        if self.jwks_caches.len() > MAX_JWKS_CACHE_ENTRIES
            && let Some(evict_key) = self
                .jwks_caches
                .iter()
                .filter(|item| item.key() != &key)
                .min_by_key(|item| item.value().1.load(Ordering::Relaxed))
                .map(|item| item.key().clone())
        {
            self.jwks_caches.remove(&evict_key);
        }
        cache
    }

    async fn resolve_principal(
        &self,
        authority: &str,
        rule: &FederationRuleRecord,
        claims: &VerifiedOidcClaims,
        now_secs: u64,
    ) -> Result<(cc_lb_storage_api::PrincipalRecord, bool), TokenExchangeError> {
        match rule.mapping_mode {
            FederationMappingMode::ExplicitPrincipal => {
                let Some(target_id) = rule.target_principal_id else {
                    return Err(TokenExchangeError::AccessDenied(
                        "explicit_principal rule has no target principal",
                    ));
                };
                let principal = PrincipalStore::get_by_id(&*self.storage, target_id)
                    .await
                    .map_err(|err| {
                        tracing::warn!(%err, "failed to load target principal");
                        TokenExchangeError::TemporarilyUnavailable("storage unavailable")
                    })?
                    .ok_or(TokenExchangeError::AccessDenied(
                        "target principal not found",
                    ))?;
                if principal.deleted_at_unix_secs.is_some() || !principal.enabled {
                    return Err(TokenExchangeError::AccessDenied(
                        "target principal is disabled or deleted",
                    ));
                }
                Ok((principal, false))
            }
            FederationMappingMode::JitHuman => {
                if claims.used_fallback_subject {
                    return Err(TokenExchangeError::AccessDenied(
                        "fallback subject tokens cannot use jit_human mapping",
                    ));
                }
                let template = rule.jit_template.clone().unwrap_or_default();
                let name = jit_principal_name(
                    template.name_prefix.as_deref(),
                    template.name_source,
                    authority,
                    &claims.sub,
                    claims.email.as_deref(),
                );
                let principal_create = PrincipalCreate {
                    name,
                    kind: PrincipalKind::Human,
                    allowed_models: template.allowed_models,
                    allowed_upstreams: template.allowed_upstreams,
                    default_limits: template.default_limits,
                    cache_keepalive: None,
                    openai_oauth_compat: None,
                };
                match self
                    .storage
                    .ensure_or_get_jit_principal_identity(
                        authority,
                        &claims.sub,
                        &rule.issuer_id,
                        &rule.id,
                        claims.email.as_deref(),
                        principal_create,
                        now_secs,
                    )
                    .await
                {
                    Ok(outcome) => {
                        if outcome.principal.deleted_at_unix_secs.is_some()
                            || !outcome.principal.enabled
                        {
                            return Err(TokenExchangeError::AccessDenied(
                                "federated principal is disabled",
                            ));
                        }
                        Ok((outcome.principal, outcome.created_new))
                    }
                    Err(StorageError::PrincipalNotFound { .. }) => Err(
                        TokenExchangeError::AccessDenied("federated principal was deleted"),
                    ),
                    Err(err) => {
                        tracing::warn!(%err, "failed to provision JIT principal identity");
                        Err(TokenExchangeError::TemporarilyUnavailable(
                            "federation storage unavailable",
                        ))
                    }
                }
            }
        }
    }

    async fn ensure_active_signing_key(
        &self,
        now_secs: u64,
    ) -> Result<(Arc<FederatedSigningKeyPair>, bool), TokenExchangeError> {
        let records = self
            .storage
            .list_federation_signing_keys()
            .await
            .map_err(|err| {
                tracing::warn!(%err, "failed to list federation signing keys");
                TokenExchangeError::TemporarilyUnavailable("signing key storage unavailable")
            })?;

        if let Some(active) = records
            .iter()
            .find(|record| record.status == SigningKeyStatus::Active)
        {
            if let Some(cached) = self.active_signing_key.read().as_ref()
                && cached.kid() == active.kid
            {
                return Ok((Arc::clone(cached), false));
            }
            let decrypted = Arc::new(
                decrypt_signing_key_pkcs8(&self.aead, &active.kid, &active.private_key_ciphertext)
                    .map_err(|reason| {
                        tracing::error!(kid = %active.kid, %reason, "failed to decrypt active federation signing key");
                        TokenExchangeError::TemporarilyUnavailable("signing key unavailable")
                    })?,
            );
            *self.active_signing_key.write() = Some(Arc::clone(&decrypted));
            return Ok((decrypted, false));
        }

        let kid = format!("fed-{}", Uuid::now_v7().simple());
        let generated = FederatedSigningKeyPair::generate(kid.clone())
            .map_err(|_| TokenExchangeError::TemporarilyUnavailable("key generation failed"))?;
        let ciphertext = encrypt_signing_key_pkcs8(&self.aead, &kid, generated.pkcs8_bytes())
            .map_err(|err| {
                tracing::error!(%err, "failed to encrypt federation signing key");
                TokenExchangeError::TemporarilyUnavailable("signing key encryption failed")
            })?;

        let record = self
            .storage
            .get_or_init_active_signing_key(
                FederationSigningKeyCreate {
                    kid: kid.clone(),
                    algorithm: "EdDSA".to_owned(),
                    public_key_b64: generated.public_key_b64().to_owned(),
                    private_key_ciphertext: ciphertext,
                },
                now_secs,
            )
            .await
            .map_err(|err| {
                tracing::warn!(%err, "failed to initialize active federation signing key");
                TokenExchangeError::TemporarilyUnavailable("signing key storage unavailable")
            })?;

        let created_new = record.kid == kid;
        let pair = if created_new {
            Arc::new(generated)
        } else {
            Arc::new(
                decrypt_signing_key_pkcs8(&self.aead, &record.kid, &record.private_key_ciphertext)
                    .map_err(|reason| {
                        tracing::error!(kid = %record.kid, %reason, "failed to decrypt bootstrapped federation signing key");
                        TokenExchangeError::TemporarilyUnavailable("signing key unavailable")
                    })?,
            )
        };
        *self.active_signing_key.write() = Some(Arc::clone(&pair));
        Ok((pair, created_new))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_exchange_audit_entry(
        request_id: &str,
        admin_action: &str,
        ts: u64,
        principal_id: &str,
        authority: &str,
        subject: &str,
        email: Option<&str>,
        status: StatusCode,
        payload: Value,
    ) -> AuditEntry {
        AuditEntry {
            ts,
            request_id: request_id.to_owned(),
            principal_id: principal_id.to_owned(),
            route: "/v1/oauth/token".to_owned(),
            upstream: "federation".to_owned(),
            status: status.as_u16(),
            input_tokens: Some(0),
            output_tokens: Some(0),
            duration_ms: 0,
            api_key_id: None,
            admin_action: Some(admin_action.to_owned()),
            actor: Some(email.unwrap_or(subject).to_owned()),
            actor_authority: Some(authority.to_owned()),
            actor_subject: Some(subject.to_owned()),
            actor_kind: Some("federated_oidc".to_owned()),
            actor_email: email.map(str::to_owned),
            payload: Some(payload),
            ..Default::default()
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn append_exchange_audit(
        &self,
        request_id: &str,
        admin_action: &str,
        ts: u64,
        principal_id: &str,
        authority: &str,
        subject: &str,
        email: Option<&str>,
        status: StatusCode,
        payload: Value,
    ) {
        let entry = Self::build_exchange_audit_entry(
            request_id,
            admin_action,
            ts,
            principal_id,
            authority,
            subject,
            email,
            status,
            payload,
        );
        #[cfg(test)]
        if let Some(hook) = self.audit_hook.as_ref() {
            hook(admin_action).await;
        }
        if let Err(err) = self.storage.append_audit(&entry).await {
            tracing::warn!(%err, "failed to record federation token exchange audit event");
        }
    }

    fn record_outcome_audit_dropped(&self, request_id: &str, reason: &'static str) {
        metrics::counter!(
            "cclb_federation_exchange_outcome_audit_dropped_total",
            "reason" => reason,
        )
        .increment(1);
        #[cfg(test)]
        if reason == "shutting_down" {
            self.outcome_audits_dropped_shutting_down
                .fetch_add(1, Ordering::Relaxed);
        }
        tracing::warn!(
            request_id,
            reason,
            "dropping federation token exchange outcome audit"
        );
    }

    fn enqueue_exchange_audit(&self, entry: AuditEntry) {
        if self.outcome_audits_closed.load(Ordering::SeqCst) {
            self.record_outcome_audit_dropped(&entry.request_id, "shutting_down");
            return;
        }
        let Ok(permit) = Arc::clone(&self.outcome_audit_semaphore).try_acquire_owned() else {
            let reason = if self.outcome_audits_closed.load(Ordering::SeqCst) {
                "shutting_down"
            } else {
                "queue_full"
            };
            self.record_outcome_audit_dropped(&entry.request_id, reason);
            return;
        };
        if self.outcome_audits_closed.load(Ordering::SeqCst) {
            drop(permit);
            self.record_outcome_audit_dropped(&entry.request_id, "shutting_down");
            return;
        }
        let storage = Arc::clone(&self.storage);
        #[cfg(test)]
        let audit_hook = self.audit_hook.clone();
        tokio::spawn(async move {
            let _permit = permit;
            #[cfg(test)]
            if let Some(hook) = audit_hook {
                let action = entry.admin_action.as_deref().unwrap_or("");
                hook(action).await;
            }
            match tokio::time::timeout(OUTCOME_AUDIT_WRITE_TIMEOUT, storage.append_audit(&entry))
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    metrics::counter!(
                        "cclb_federation_exchange_outcome_audit_dropped_total",
                        "reason" => "storage_error",
                    )
                    .increment(1);
                    tracing::warn!(
                        %err,
                        request_id = %entry.request_id,
                        "failed to record federation token exchange outcome audit event"
                    );
                }
                Err(_) => {
                    metrics::counter!(
                        "cclb_federation_exchange_outcome_audit_dropped_total",
                        "reason" => "timeout",
                    )
                    .increment(1);
                    tracing::warn!(
                        request_id = %entry.request_id,
                        "timed out recording federation token exchange outcome audit event"
                    );
                }
            }
        });
    }

    pub async fn drain_outcome_audits(&self, timeout: Duration) -> bool {
        // Permanently close outcome admission before acquiring permits so late
        // post-timeout exchanges cannot slip in after drain completes or times out.
        self.outcome_audits_closed.store(true, Ordering::SeqCst);
        let count = u32::try_from(MAX_INFLIGHT_OUTCOME_AUDITS).unwrap_or(u32::MAX);
        match tokio::time::timeout(timeout, self.outcome_audit_semaphore.acquire_many(count)).await
        {
            Ok(Ok(_permits)) => true,
            Ok(Err(_closed)) => true,
            Err(_) => {
                metrics::counter!(
                    "cclb_federation_exchange_outcome_audit_dropped_total",
                    "reason" => "shutdown_timeout",
                )
                .increment(1);
                tracing::warn!(
                    timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                    "timed out draining federation token exchange outcome audit tasks"
                );
                false
            }
        }
    }
}

#[derive(Deserialize)]
struct PeekIssuerClaims {
    #[serde(default)]
    iss: Option<String>,
}

pub fn peek_unverified_issuer(assertion: &str) -> Result<String, TokenExchangeError> {
    let mut parts = assertion.split('.');
    let Some(_header) = parts.next() else {
        return Err(TokenExchangeError::InvalidGrant("malformed JWT assertion"));
    };
    let Some(payload_b64) = parts.next() else {
        return Err(TokenExchangeError::InvalidGrant("malformed JWT assertion"));
    };
    let Some(_sig) = parts.next() else {
        return Err(TokenExchangeError::InvalidGrant("malformed JWT assertion"));
    };
    if parts.next().is_some() {
        return Err(TokenExchangeError::InvalidGrant("malformed JWT assertion"));
    }
    let payload_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|_| TokenExchangeError::InvalidGrant("invalid JWT payload encoding"))?;
    if payload_bytes.len() > MAX_PEEK_PAYLOAD_BYTES {
        return Err(TokenExchangeError::InvalidGrant("JWT payload too large"));
    }
    let parsed: PeekIssuerClaims = serde_json::from_slice(&payload_bytes)
        .map_err(|_| TokenExchangeError::InvalidGrant("invalid JWT claims JSON"))?;
    match parsed.iss {
        Some(iss) if !iss.trim().is_empty() => Ok(iss),
        _ => Err(TokenExchangeError::InvalidGrant("missing issuer claim")),
    }
}

enum RuleSelection<'a> {
    Selected(&'a FederationRuleRecord),
    NoMatch,
    Ambiguous { candidate_ids: Vec<&'a str> },
}

fn rule_accepts_claims(rule: &FederationRuleRecord, claims: &VerifiedOidcClaims) -> bool {
    if claims.used_fallback_subject
        && (!rule.match_claims.allow_fallback_subject
            || rule.mapping_mode != FederationMappingMode::ExplicitPrincipal
            || rule.match_claims.sub_exact.is_none())
    {
        return false;
    }
    matches_rule(claims, &rule.match_claims)
}

fn select_matching_rule_with_hint<'a>(
    rules: &'a [FederationRuleRecord],
    claims: &VerifiedOidcClaims,
    rule_id_hint: Option<&str>,
) -> RuleSelection<'a> {
    let mut matching = rules.iter().filter(|rule| {
        rule.enabled
            && rule_id_hint.is_none_or(|hint| rule.id == hint)
            && rule_accepts_claims(rule, claims)
    });
    let Some(first) = matching.next() else {
        return RuleSelection::NoMatch;
    };
    if rule_id_hint.is_some() {
        return RuleSelection::Selected(first);
    }
    let Some(second) = matching.next() else {
        return RuleSelection::Selected(first);
    };
    let matching: Vec<_> = [first, second].into_iter().chain(matching).collect();
    let mut survivors = matching.iter().copied().filter(|a| {
        !matching.iter().any(|b| {
            !std::ptr::eq(*a, *b)
                && match_claims_narrower(&b.match_claims, &a.match_claims)
                && !match_claims_narrower(&a.match_claims, &b.match_claims)
        })
    });
    let Some(first) = survivors.next() else {
        return RuleSelection::NoMatch;
    };
    let Some(second) = survivors.next() else {
        return RuleSelection::Selected(first);
    };
    RuleSelection::Ambiguous {
        candidate_ids: [first, second]
            .into_iter()
            .chain(survivors)
            .map(|rule| rule.id.as_str())
            .collect(),
    }
}

fn email_domain(email: &str) -> Option<&str> {
    email.split_once('@').map(|(_, domain)| domain)
}

fn requires_verified_email(m: &FederationMatchClaims) -> bool {
    (m.email.is_some() || m.email_domain.is_some()) && !m.allow_unverified_email
}

fn match_claims_narrower(b: &FederationMatchClaims, a: &FederationMatchClaims) -> bool {
    fn is_subset(b: &[String], a: &[String]) -> bool {
        a.is_empty() || (!b.is_empty() && b.iter().all(|item| a.contains(item)))
    }

    a.sub_exact
        .as_ref()
        .is_none_or(|exact| b.sub_exact.as_ref() == Some(exact))
        && a.sub_prefix.as_ref().is_none_or(|prefix| {
            b.sub_exact
                .as_ref()
                .or(b.sub_prefix.as_ref())
                .is_some_and(|s| s.starts_with(prefix))
        })
        && (!requires_verified_email(a) || requires_verified_email(b))
        && (a.allow_fallback_subject || !b.allow_fallback_subject)
        && a.email.as_deref().is_none_or(|email| {
            b.email
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(email))
        })
        && a.email_domain.as_deref().is_none_or(|domain| {
            b.email_domain
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(domain))
                || b.email
                    .as_deref()
                    .and_then(email_domain)
                    .is_some_and(|s| s.eq_ignore_ascii_case(domain))
        })
        && is_subset(&b.groups_any, &a.groups_any)
        && is_subset(&b.audiences_any, &a.audiences_any)
        && a.exact_claims
            .iter()
            .all(|(key, value)| b.exact_claims.get(key) == Some(value))
}

pub fn matches_rule(claims: &VerifiedOidcClaims, m: &FederationMatchClaims) -> bool {
    if let Some(sub_exact) = m.sub_exact.as_deref()
        && claims.sub != sub_exact
    {
        return false;
    }
    if let Some(sub_prefix) = m.sub_prefix.as_deref()
        && !claims.sub.starts_with(sub_prefix)
    {
        return false;
    }
    if requires_verified_email(m) && claims.email_verified != Some(true) {
        return false;
    }
    if let Some(expected_email) = m.email.as_deref()
        && !claims
            .email
            .as_deref()
            .is_some_and(|actual| actual.eq_ignore_ascii_case(expected_email))
    {
        return false;
    }
    if let Some(expected_domain) = m.email_domain.as_deref()
        && !claims
            .email
            .as_deref()
            .and_then(email_domain)
            .is_some_and(|domain| domain.eq_ignore_ascii_case(expected_domain))
    {
        return false;
    }
    if !m.groups_any.is_empty()
        && !m
            .groups_any
            .iter()
            .any(|expected| claims.groups.iter().any(|actual| actual == expected))
    {
        return false;
    }
    if !m.audiences_any.is_empty()
        && !m
            .audiences_any
            .iter()
            .any(|audience| claims.audiences.contains(audience))
    {
        return false;
    }
    for (claim_name, expected_val) in &m.exact_claims {
        let Some(actual) = claims.raw_claims.get(claim_name) else {
            return false;
        };
        let matched = match actual {
            Value::String(s) => s == expected_val,
            Value::Bool(b) => b.to_string() == *expected_val,
            Value::Number(n) => n.to_string() == *expected_val,
            _ => false,
        };
        if !matched {
            return false;
        }
    }
    true
}

enum ServingViewState {
    Ready,
    PrincipalDisabled,
    NotReady,
}

fn map_exchange_err_to_authn(err: TokenExchangeError) -> BuiltinAuthError {
    match err {
        TokenExchangeError::TemporarilyUnavailable(_) => BuiltinAuthError::Unavailable,
        TokenExchangeError::AccessDenied(msg)
            if msg.contains("disabled") || msg.contains("deleted") =>
        {
            BuiltinAuthError::PrincipalDisabled
        }
        TokenExchangeError::AccessDenied(_) => BuiltinAuthError::AccessDenied,
        TokenExchangeError::InvalidGrant(_) => BuiltinAuthError::SignatureMismatch,
        TokenExchangeError::Disabled
        | TokenExchangeError::RateLimited { .. }
        | TokenExchangeError::UnsupportedGrantType
        | TokenExchangeError::PayloadTooLarge(_)
        | TokenExchangeError::InvalidRequest(_) => BuiltinAuthError::InvalidFormat,
    }
}

fn inspect_serving_view(
    view: &PrincipalView,
    principal_id: &str,
    required_kid: Option<&str>,
) -> ServingViewState {
    match view.principal_status(principal_id) {
        PrincipalStatus::Disabled => ServingViewState::PrincipalDisabled,
        PrincipalStatus::Missing => ServingViewState::NotReady,
        PrincipalStatus::Active => match required_kid {
            Some(kid) => {
                if view
                    .federation_verifier()
                    .is_some_and(|verifier| verifier.has_kid(kid))
                {
                    ServingViewState::Ready
                } else {
                    ServingViewState::NotReady
                }
            }
            None => ServingViewState::Ready,
        },
    }
}

fn is_loopback_jwks_source(source: &JwksSource) -> bool {
    let raw = match source {
        JwksSource::JwksUrl(u) => u.as_str(),
        JwksSource::OidcDiscovery { issuer_url } => issuer_url.as_str(),
        JwksSource::Inline(_) => return false,
    };
    Url::parse(raw).ok().is_some_and(|url| {
        url.scheme() == "http"
            && url
                .host_str()
                .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]"))
    })
}

const MAX_JIT_NAME_LEN: usize = 128;
const MAX_JIT_PREFIX_LEN: usize = 32;

fn jit_principal_name(
    name_prefix: Option<&str>,
    name_source: FederationJitNameSource,
    authority: &str,
    sub: &str,
    email: Option<&str>,
) -> String {
    let prefix = name_prefix
        .map(sanitize_name_fragment)
        .map(|s| {
            let clipped: String = s.chars().take(MAX_JIT_PREFIX_LEN).collect();
            clipped.trim_end_matches('-').to_owned()
        })
        .filter(|s| !s.is_empty());
    let base = match name_source {
        FederationJitNameSource::Email => email
            .map(sanitize_email_name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| sanitize_name_fragment(sub)),
        FederationJitNameSource::EmailLocal => email
            .and_then(|e| e.trim().split_once('@').map(|(u, _)| u))
            .map(sanitize_name_fragment)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| sanitize_name_fragment(sub)),
        FederationJitNameSource::Sub => sanitize_name_fragment(sub),
    };
    let candidate = if base.is_empty() {
        let hash = short_identity_hash(authority, sub);
        match prefix {
            Some(p) => format!("{p}-{hash}"),
            None => format!("user-{hash}"),
        }
    } else {
        match prefix {
            Some(p) => format!("{p}-{base}"),
            None => base,
        }
    };
    let guarded = if candidate.starts_with("system.") || Uuid::parse_str(&candidate).is_ok() {
        format!("user-{candidate}")
    } else {
        candidate
    };
    if guarded.chars().count() <= MAX_JIT_NAME_LEN {
        return guarded;
    }

    // Reserve `-{8hex}` so long names retain an identifiable head without colliding or ending on `.`/`-`.
    let hash = short_identity_hash(authority, sub);
    let max_head_len = MAX_JIT_NAME_LEN - (1 + hash.len());
    let head: String = guarded.chars().take(max_head_len).collect();
    let trimmed_head = head.trim_end_matches(['-', '.']);
    if trimmed_head.is_empty() {
        format!("user-{hash}")
    } else {
        format!("{trimmed_head}-{hash}")
    }
}

fn short_identity_hash(authority: &str, sub: &str) -> String {
    let hash = Sha256::digest(format!("{authority}\0{sub}").as_bytes());
    let mut suffix = String::with_capacity(8);
    for byte in &hash[..4] {
        use std::fmt::Write as _;
        let _ = write!(&mut suffix, "{byte:02x}");
    }
    suffix
}

fn sanitize_email_name(raw: &str) -> String {
    let Some((local, domain)) = raw.trim().split_once('@') else {
        return String::new();
    };
    if domain.contains('@') {
        return String::new();
    }
    let clean_local: String = local
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | '-') {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let clean_local = clean_local.trim_matches('-');
    let clean_domain: String = domain
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-') {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let clean_domain = clean_domain.trim_matches(|ch| ch == '-' || ch == '.');
    if clean_local.is_empty() || clean_domain.is_empty() {
        return String::new();
    }
    format!("{clean_local}@{clean_domain}")
}

fn sanitize_name_fragment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    cleaned.trim_matches('-').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn sample_claims() -> VerifiedOidcClaims {
        VerifiedOidcClaims {
            iss: "https://accounts.google.com".to_owned(),
            sub: "user-123".to_owned(),
            used_fallback_subject: false,
            exp: 2_000_000_000,
            nbf: None,
            iat: Some(1_900_000_000),
            email: Some("Alice@Example.COM".to_owned()),
            email_verified: Some(true),
            groups: vec!["eng".to_owned(), "platform".to_owned()],
            audiences: vec!["a".to_owned()],
            raw_claims: json!({
                "hd": "example.com",
                "org_id": 42,
                "active": true
            }),
        }
    }

    fn rule(id: &str, match_claims: FederationMatchClaims) -> FederationRuleRecord {
        FederationRuleRecord {
            id: id.to_owned(),
            issuer_id: "issuer".to_owned(),
            name: id.to_owned(),
            match_claims,
            mapping_mode: FederationMappingMode::ExplicitPrincipal,
            target_principal_id: Some(Uuid::nil()),
            jit_template: None,
            token_ttl_secs: 900,
            enabled: true,
            seeded_by_config: false,
            revision: 0,
            created_at_unix_secs: 0,
            updated_at_unix_secs: 0,
        }
    }

    #[test]
    fn rule_selection_resolves_specificity_without_breaking_ties() {
        let claims = sample_claims();
        let exact = FederationMatchClaims {
            sub_exact: Some("user-123".into()),
            ..Default::default()
        };
        let broad = rule("a", FederationMatchClaims::default());
        let exact_b = rule("b", exact.clone());
        let exact_c = rule("c", exact);
        for rules in [
            [broad.clone(), exact_b.clone()],
            [exact_b.clone(), broad.clone()],
        ] {
            assert!(
                matches!(select_matching_rule_with_hint(&rules, &claims, None), RuleSelection::Selected(r) if r.id == "b")
            );
        }
        let rules = [broad, exact_b, exact_c];
        assert!(matches!(
            select_matching_rule_with_hint(&rules, &claims, None),
            RuleSelection::Ambiguous { candidate_ids } if candidate_ids == ["b", "c"]
        ));
    }

    #[test]
    fn fallback_subject_requires_explicit_rule_opt_in_and_isolates_primary_rules() {
        let mut fallback_claims = sample_claims();
        fallback_claims.used_fallback_subject = true;
        let primary_claims = sample_claims();

        let mut jit_exact = rule(
            "jit",
            FederationMatchClaims {
                sub_exact: Some("user-123".into()),
                allow_fallback_subject: true,
                ..Default::default()
            },
        );
        jit_exact.mapping_mode = FederationMappingMode::JitHuman;

        let explicit_prefix = rule(
            "prefix",
            FederationMatchClaims {
                sub_prefix: Some("user-".into()),
                allow_fallback_subject: true,
                ..Default::default()
            },
        );

        let primary_only_exact = rule(
            "primary-exact",
            FederationMatchClaims {
                sub_exact: Some("user-123".into()),
                allow_fallback_subject: false,
                ..Default::default()
            },
        );

        let fallback_exact = rule(
            "fallback-exact",
            FederationMatchClaims {
                sub_exact: Some("user-123".into()),
                allow_fallback_subject: true,
                ..Default::default()
            },
        );

        // Collision guard: enabling fallback on an issuer must not allow an empty-sub fallback
        // token whose fallback claim matches an existing primary sub_exact rule.
        assert!(matches!(
            select_matching_rule_with_hint(
                &[
                    jit_exact.clone(),
                    explicit_prefix.clone(),
                    primary_only_exact.clone()
                ],
                &fallback_claims,
                None
            ),
            RuleSelection::NoMatch
        ));

        // When both a primary-only rule and a fallback-capable rule exist for the same sub_exact,
        // fallback tokens select only the opted-in rule while primary tokens prefer the narrower
        // primary-only rule without ambiguity.
        assert!(matches!(
            select_matching_rule_with_hint(
                &[
                    jit_exact,
                    explicit_prefix,
                    primary_only_exact.clone(),
                    fallback_exact.clone(),
                ],
                &fallback_claims,
                None
            ),
            RuleSelection::Selected(r) if r.id == "fallback-exact"
        ));
        assert!(matches!(
            select_matching_rule_with_hint(
                &[primary_only_exact, fallback_exact],
                &primary_claims,
                None
            ),
            RuleSelection::Selected(r) if r.id == "primary-exact"
        ));
    }

    #[test]
    fn audience_selection_and_hints_only_use_enabled_matching_rules() {
        let mut claims = sample_claims();
        let audience = |audience: &str| FederationMatchClaims {
            audiences_any: vec![audience.to_owned()],
            ..Default::default()
        };
        let mut rules = [rule("for-a", audience("a")), rule("for-b", audience("b"))];
        assert!(
            matches!(select_matching_rule_with_hint(&rules, &claims, None), RuleSelection::Selected(r) if r.id == "for-a")
        );
        assert!(matches!(
            select_matching_rule_with_hint(&rules, &claims, Some("for-b")),
            RuleSelection::NoMatch
        ));
        claims.audiences.push("b".into());
        assert!(matches!(
            select_matching_rule_with_hint(&rules, &claims, None),
            RuleSelection::Ambiguous { candidate_ids } if candidate_ids == ["for-a", "for-b"]
        ));
        assert!(
            matches!(select_matching_rule_with_hint(&rules, &claims, Some("for-b")), RuleSelection::Selected(r) if r.id == "for-b")
        );
        if let Some(rule) = rules.last_mut() {
            rule.enabled = false;
        }
        assert!(matches!(
            select_matching_rule_with_hint(&rules, &claims, Some("for-b")),
            RuleSelection::NoMatch
        ));
        claims.audiences.clear();
        assert!(matches!(
            select_matching_rule_with_hint(&rules, &claims, None),
            RuleSelection::NoMatch
        ));
        claims.raw_claims["aud"] = json!(["a"]);
        assert!(!matches_rule(
            &claims,
            &FederationMatchClaims {
                exact_claims: BTreeMap::from([("aud".into(), "a".into())]),
                ..Default::default()
            }
        ));
    }

    #[test]
    fn subject_specificity_and_unsatisfiable_rules() {
        let subject = |exact: Option<&str>, prefix: Option<&str>| FederationMatchClaims {
            sub_exact: exact.map(str::to_owned),
            sub_prefix: prefix.map(str::to_owned),
            ..Default::default()
        };
        assert!(match_claims_narrower(
            &subject(Some("user-123"), None),
            &subject(None, Some("user-"))
        ));
        assert!(match_claims_narrower(
            &subject(None, Some("user-1")),
            &subject(None, Some("user-"))
        ));
        let exact = subject(Some("different"), None);
        let prefix = subject(None, Some("user-"));
        assert!(!match_claims_narrower(&exact, &prefix));
        assert!(!match_claims_narrower(&prefix, &exact));
        let rules = [
            rule("unsatisfiable", subject(Some("user-123"), Some("zzz"))),
            rule("live", FederationMatchClaims::default()),
        ];
        assert!(
            matches!(select_matching_rule_with_hint(&rules, &sample_claims(), None), RuleSelection::Selected(r) if r.id == "live")
        );
    }

    #[test]
    fn email_specificity_uses_matchers_domain_and_verification_semantics() {
        let mut claims = sample_claims();
        let domain = FederationMatchClaims {
            email_domain: Some("example.com".into()),
            ..Default::default()
        };
        let verified = FederationMatchClaims {
            email: Some("alice@example.com".into()),
            ..Default::default()
        };
        let loose = FederationMatchClaims {
            allow_unverified_email: true,
            ..verified.clone()
        };
        let rules = [
            rule("domain", domain.clone()),
            rule("loose", loose),
            rule("verified", verified),
        ];
        assert!(
            matches!(select_matching_rule_with_hint(&rules, &claims, None), RuleSelection::Selected(r) if r.id == "verified")
        );
        claims.email_verified = Some(false);
        assert!(
            matches!(select_matching_rule_with_hint(&rules, &claims, None), RuleSelection::Selected(r) if r.id == "loose")
        );

        claims.email = Some("a@good.com@evil.com".into());
        claims.email_verified = Some(true);
        let address = FederationMatchClaims {
            email: claims.email.clone(),
            ..Default::default()
        };
        for (expected, matches) in [("good.com@evil.com", true), ("evil.com", false)] {
            let domain = FederationMatchClaims {
                email_domain: Some(expected.into()),
                ..domain.clone()
            };
            assert_eq!(matches_rule(&claims, &domain), matches);
            assert_eq!(match_claims_narrower(&address, &domain), matches);
        }
    }

    #[test]
    fn groups_exact_claims_and_cross_axis_specificity() {
        let groups = |groups: &[&str]| FederationMatchClaims {
            groups_any: groups.iter().map(|g| (*g).to_owned()).collect(),
            ..Default::default()
        };
        let claims = sample_claims();
        let base = groups(&["eng"]);
        assert!(match_claims_narrower(&base, &groups(&["eng", "platform"])));
        let broad = FederationMatchClaims {
            exact_claims: BTreeMap::from([("hd".into(), "example.com".into())]),
            ..Default::default()
        };
        let mut narrow = broad.clone();
        narrow.exact_claims.insert("org_id".into(), "42".into());
        let rules = [rule("broad", broad), rule("narrow", narrow)];
        assert!(
            matches!(select_matching_rule_with_hint(&rules, &claims, None), RuleSelection::Selected(r) if r.id == "narrow")
        );
        for rules in [
            [
                rule("a", groups(&["eng", "other"])),
                rule("b", groups(&["platform", "other"])),
            ],
            [
                rule("a", base),
                rule(
                    "b",
                    FederationMatchClaims {
                        email: Some("alice@example.com".into()),
                        ..Default::default()
                    },
                ),
            ],
        ] {
            assert!(matches!(
                select_matching_rule_with_hint(&rules, &claims, None),
                RuleSelection::Ambiguous { .. }
            ));
        }
    }

    #[test]
    fn signing_key_aead_roundtrip_and_aad_isolation() {
        let aead = AeadService::from_master_key([0x55; 32]);
        let pair = FederatedSigningKeyPair::generate("kid-a".to_owned()).unwrap();
        let ct = encrypt_signing_key_pkcs8(&aead, "kid-a", pair.pkcs8_bytes()).unwrap();
        let recovered = decrypt_signing_key_pkcs8(&aead, "kid-a", &ct).unwrap();
        assert_eq!(recovered.public_key_b64(), pair.public_key_b64());
        assert!(decrypt_signing_key_pkcs8(&aead, "kid-b", &ct).is_err());
    }

    #[test]
    fn match_claims_enforces_email_verification_and_exact_claims() {
        let mut claims = sample_claims();
        let domain_rule = FederationMatchClaims {
            email_domain: Some("example.com".to_owned()),
            groups_any: vec!["platform".to_owned()],
            exact_claims: BTreeMap::from([("hd".to_owned(), "example.com".to_owned())]),
            ..Default::default()
        };
        assert!(matches_rule(&claims, &domain_rule));

        claims.email_verified = Some(false);
        assert!(!matches_rule(&claims, &domain_rule));

        let unverified_allowed = FederationMatchClaims {
            allow_unverified_email: true,
            ..domain_rule
        };
        assert!(matches_rule(&claims, &unverified_allowed));
    }

    #[test]
    fn peek_unverified_issuer_extracts_iss_and_rejects_malformed() {
        let payload = URL_SAFE_NO_PAD.encode(br#"{"iss":"https://accounts.google.com","sub":"1"}"#);
        let jwt = format!("e30.{payload}.sig");
        assert_eq!(
            peek_unverified_issuer(&jwt).unwrap(),
            "https://accounts.google.com"
        );
        assert!(peek_unverified_issuer("not-a-jwt").is_err());
        let no_iss = format!("e30.{}.sig", URL_SAFE_NO_PAD.encode(br#"{"sub":"1"}"#));
        assert!(peek_unverified_issuer(&no_iss).is_err());
    }

    async fn open_sqlite_for_fed_tests(dir: &tempfile::TempDir) -> Arc<dyn Storage> {
        use cc_lb_storage_api::MetaStore;
        let path = dir.path().join("fed.sqlite");
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let storage = cc_lb_storage_sqlite::open_sqlite(&url, Arc::new(cc_lb_clock::SystemClock))
            .await
            .unwrap();
        storage.initialize().await.unwrap();
        Arc::new(storage)
    }

    fn sign_test_oidc_jwt(
        kid: &str,
        iss: &str,
        aud: &str,
        sub: &str,
        exp: u64,
        pkcs8: &[u8],
    ) -> String {
        use ring::rand::SystemRandom;
        use ring::signature::EcdsaKeyPair;
        let rng = SystemRandom::new();
        let kp = EcdsaKeyPair::from_pkcs8(
            &ring::signature::ECDSA_P256_SHA256_FIXED_SIGNING,
            pkcs8,
            &rng,
        )
        .unwrap();
        let h = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&json!({"alg": "ES256", "kid": kid, "typ": "JWT"})).unwrap(),
        );
        let c = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(&json!({
                "iss": iss,
                "aud": aud,
                "sub": sub,
                "email": "alice@example.com",
                "email_verified": true,
                "exp": exp,
            }))
            .unwrap(),
        );
        let msg = format!("{h}.{c}");
        let sig = kp.sign(&rng, msg.as_bytes()).unwrap();
        format!("{msg}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()))
    }

    fn p256_key_and_jwks(kid: &str) -> (Vec<u8>, String) {
        use ring::rand::SystemRandom;
        use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _};
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).unwrap();
        let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref(), &rng)
            .unwrap();
        let pub_bytes = kp.public_key().as_ref();
        let x = URL_SAFE_NO_PAD.encode(&pub_bytes[1..33]);
        let y = URL_SAFE_NO_PAD.encode(&pub_bytes[33..65]);
        let jwks = json!({
            "keys": [{
                "kid": kid,
                "kty": "EC",
                "crv": "P-256",
                "alg": "ES256",
                "use": "sig",
                "x": x,
                "y": y,
            }]
        })
        .to_string();
        (pkcs8.as_ref().to_vec(), jwks)
    }

    #[tokio::test]
    async fn jwks_cache_separates_recreated_issuers_and_shares_concurrent_first_build() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open_sqlite_for_fed_tests(&dir).await;
        let aead = Arc::new(AeadService::from_master_key([0x11; 32]));
        let clock: ClockHandle = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_700_000_000));
        let svc = Arc::new(
            FederationService::new(
                storage,
                aead,
                clock,
                FederationServiceConfig::default(),
                None,
            )
            .with_reject_delay(Duration::ZERO),
        );

        let (_k1, jwks1) = p256_key_and_jwks("k1");
        let (_k2, jwks2) = p256_key_and_jwks("k2");
        let mut issuer = cc_lb_storage_api::FederationIssuerRecord {
            id: "recreated-id".to_owned(),
            name: "test".to_owned(),
            issuer_url: "https://idp.example.com".to_owned(),
            jwks_uri: None,
            inline_jwks: Some(jwks1),
            proxy_header: None,
            fallback_subject_claim: None,
            audiences: vec!["cc-lb".to_owned()],
            enabled: true,
            seeded_by_config: false,
            revision: 0,
            created_at_unix_secs: 1_700_000_000,
            updated_at_unix_secs: 1_700_000_000,
        };

        let c1a = svc.jwks_cache_for_issuer(&issuer, false);
        let c1b = svc.jwks_cache_for_issuer(&issuer, false);
        assert!(Arc::ptr_eq(&c1a, &c1b));
        assert!(c1a.get("k1").await.is_ok());

        // Delete & recreate with same explicit ID at rev 0 but new inline_jwks/created_at.
        issuer.inline_jwks = Some(jwks2);
        issuer.created_at_unix_secs = 1_700_000_100;
        let c2 = svc.jwks_cache_for_issuer(&issuer, false);
        assert!(!Arc::ptr_eq(&c1a, &c2));
        assert!(c2.get("k2").await.is_ok());
        assert!(c2.get("k1").await.is_err());
    }

    #[tokio::test]
    async fn serving_view_check_coalesces_reconcile_and_live_clock_rejects_expired_assertion() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open_sqlite_for_fed_tests(&dir).await;
        let aead = Arc::new(AeadService::from_master_key([0x22; 32]));
        let clock = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_700_000_000));
        let clock_handle: ClockHandle = clock.clone();

        let (pkcs8, jwks) = p256_key_and_jwks("idp-k1");
        let issuer = storage
            .create_federation_issuer(
                cc_lb_storage_api::FederationIssuerCreate {
                    id: Some("iss-1".to_owned()),
                    name: "iss-1".to_owned(),
                    issuer_url: "https://idp.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some(jwks),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();
        storage
            .create_federation_rule(
                cc_lb_storage_api::FederationRuleCreate {
                    id: Some("rule-1".to_owned()),
                    issuer_id: issuer.id.clone(),
                    name: "jit".to_owned(),
                    match_claims: FederationMatchClaims::default(),
                    mapping_mode: FederationMappingMode::JitHuman,
                    target_principal_id: None,
                    jit_template: Some(cc_lb_storage_api::FederationJitTemplate::default()),
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();

        let view_slot: Arc<Mutex<Arc<PrincipalView>>> =
            Arc::new(Mutex::new(Arc::new(PrincipalView::for_tests(
                "unrelated",
                true,
                Vec::new(),
                Vec::new(),
                std::collections::HashMap::new(),
            ))));
        let reconcile_calls = Arc::new(AtomicU64::new(0));
        let publish_on_reconcile = Arc::new(std::sync::atomic::AtomicBool::new(false));

        let storage_for_reconcile = Arc::clone(&storage);
        let aead_for_reconcile = Arc::clone(&aead);
        let view_for_reconcile = Arc::clone(&view_slot);
        let calls_for_reconcile = Arc::clone(&reconcile_calls);
        let publish_flag = Arc::clone(&publish_on_reconcile);
        let trigger: ReconcileCallback = Arc::new(move || {
            let storage = Arc::clone(&storage_for_reconcile);
            let aead = Arc::clone(&aead_for_reconcile);
            let view_slot = Arc::clone(&view_for_reconcile);
            let calls = Arc::clone(&calls_for_reconcile);
            let publish = publish_flag.load(Ordering::Acquire);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::AcqRel);
                if publish {
                    let principals = PrincipalStore::list(&*storage, 0, 100, false)
                        .await
                        .unwrap();
                    let db_keys = storage.list_federation_signing_keys().await.unwrap();
                    let mut vkeys = std::collections::HashMap::new();
                    for k in db_keys {
                        let pair =
                            decrypt_signing_key_pkcs8(&aead, &k.kid, &k.private_key_ciphertext)
                                .unwrap();
                        vkeys.insert(k.kid.clone(), Arc::new(pair.verifying_key()));
                    }
                    let verifier = Arc::new(cc_lb_oidc::FederatedTokenVerifier::with_keys(
                        "cc-lb", vkeys,
                    ));
                    let view =
                        PrincipalView::from_db(&principals, std::collections::HashMap::new())
                            .with_federation_verifier(verifier);
                    *view_slot.lock() = Arc::new(view);
                }
            })
        });

        let svc = FederationService::new(
            Arc::clone(&storage),
            aead,
            clock_handle,
            FederationServiceConfig::default(),
            Some(trigger),
        )
        .with_reject_delay(Duration::ZERO)
        .with_serving_view_loader({
            let view_slot = Arc::clone(&view_slot);
            Arc::new(move || Arc::clone(&view_slot.lock()))
        });

        // Assertion expires at 1_700_000_030.
        let assertion = sign_test_oidc_jwt(
            "idp-k1",
            "https://idp.example.com",
            "cc-lb",
            "alice",
            1_700_000_030,
            &pkcs8,
        );

        // 1. Reconcile does not populate serving view -> 503 Unavailable instead of minting an unaccepted 200.
        let err = svc
            .exchange_jwt_bearer(JWT_BEARER_GRANT_TYPE, &assertion, None, None, None)
            .await
            .unwrap_err();
        assert_eq!(err.status_code(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(reconcile_calls.load(Ordering::Acquire), 1);

        // 2. Now reconcile publishes serving view; advance clock by 80s (> leeway 60s, past exp 1_700_000_030)
        //    -> rejected as InvalidGrant.
        publish_on_reconcile.store(true, Ordering::Release);
        clock.advance_secs(100);
        let expired_err = svc
            .exchange_jwt_bearer(JWT_BEARER_GRANT_TYPE, &assertion, None, None, None)
            .await
            .unwrap_err();
        assert_eq!(expired_err.status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(expired_err.oauth_error_code(), "invalid_grant");

        // 3. Valid assertion with created_new_key == false (key already created in DB by attempt 1)
        //    still heals local serving view via reconcile and returns 200 with exact remaining lifetime.
        let fresh_assertion = sign_test_oidc_jwt(
            "idp-k1",
            "https://idp.example.com",
            "cc-lb",
            "alice",
            1_700_000_400,
            &pkcs8,
        );
        let resp = svc
            .exchange_jwt_bearer(JWT_BEARER_GRANT_TYPE, &fresh_assertion, None, None, None)
            .await
            .expect("healed serving view must issue token");
        assert_eq!(resp.expires_in, 300);

        // 4. Subsequent rejection burst rolls up suppressed audit counts after bucket refill.
        for _ in 0..15 {
            let _ = svc
                .record_failure_and_audit(
                    TokenExchangeError::InvalidGrant("burst test"),
                    Some("https://idp.example.com"),
                    Some("iss-1"),
                    Some("alice"),
                    None,
                )
                .await;
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = svc
            .record_failure_and_audit(
                TokenExchangeError::InvalidGrant("after refill"),
                Some("https://idp.example.com"),
                Some("iss-1"),
                Some("alice"),
                None,
            )
            .await;
        let audits = storage
            .query_recent_audit(
                cc_lb_storage_api::AuditQueryScope::All,
                0,
                u64::MAX,
                100,
                true,
            )
            .await
            .unwrap();
        let rollup_found = audits.iter().any(|a| {
            a.admin_action.as_deref() == Some("federation_token_exchange_denied")
                && a.payload
                    .as_ref()
                    .and_then(|p| p.get("suppressed_count"))
                    .and_then(|v| v.as_u64())
                    .is_some_and(|n| n > 0)
        });
        assert!(
            rollup_found,
            "expected suppressed_count in denial audit rollup"
        );
    }

    #[tokio::test]
    async fn stale_issuer_lookup_does_not_evict_newer_jwks_cache() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open_sqlite_for_fed_tests(&dir).await;
        let aead = Arc::new(AeadService::from_master_key([0x24; 32]));
        let clock: ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let svc = FederationService::new(
            storage,
            aead,
            clock,
            FederationServiceConfig::default(),
            None,
        );

        let (_, jwks_old) = p256_key_and_jwks("k-old");
        let (_, jwks_new) = p256_key_and_jwks("k-new");
        let old_issuer = cc_lb_storage_api::FederationIssuerRecord {
            id: "iss-gen".to_owned(),
            name: "gen".to_owned(),
            issuer_url: "https://gen.example.com".to_owned(),
            jwks_uri: None,
            inline_jwks: Some(jwks_old),
            proxy_header: None,
            fallback_subject_claim: None,
            audiences: vec!["cc-lb".to_owned()],
            enabled: true,
            seeded_by_config: false,
            revision: 0,
            created_at_unix_secs: 1_700_000_000,
            updated_at_unix_secs: 1_700_000_000,
        };
        let mut new_issuer = old_issuer.clone();
        new_issuer.revision = 1;
        new_issuer.inline_jwks = Some(jwks_new.clone());

        let newer_first = svc.jwks_cache_for_issuer(&new_issuer, false);
        let older_first = svc.jwks_cache_for_issuer(&old_issuer, false);
        assert!(!Arc::ptr_eq(&newer_first, &older_first));
        let newer_again = svc.jwks_cache_for_issuer(&new_issuer, false);
        assert!(
            Arc::ptr_eq(&newer_first, &newer_again),
            "older issuer call must not evict newer revision's JWKS cache"
        );

        // Even when deleted and recreated at rev 0 within the exact same second,
        // an older rev 1 request cannot evict the recreated rev 0 cache.
        let mut recreated_rev0 = old_issuer;
        let (_, jwks_recreated) = p256_key_and_jwks("k-recreated");
        recreated_rev0.inline_jwks = Some(jwks_recreated);
        let recreated_first = svc.jwks_cache_for_issuer(&recreated_rev0, false);
        let _edited_old_call = svc.jwks_cache_for_issuer(&new_issuer, false);
        let recreated_again = svc.jwks_cache_for_issuer(&recreated_rev0, false);
        assert!(
            Arc::ptr_eq(&recreated_first, &recreated_again),
            "edited prior issuer row must not evict same-second recreated rev-0 cache"
        );
    }

    #[tokio::test]
    async fn concurrent_serving_view_waiters_coalesce_without_retry_cascade() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open_sqlite_for_fed_tests(&dir).await;
        let aead = Arc::new(AeadService::from_master_key([0x25; 32]));
        let clock: ClockHandle = Arc::new(cc_lb_clock::SystemClock);
        let reconcile_calls = Arc::new(AtomicU64::new(0));
        let calls_ref = Arc::clone(&reconcile_calls);
        let trigger: ReconcileCallback = Arc::new(move || {
            let calls = Arc::clone(&calls_ref);
            Box::pin(async move {
                calls.fetch_add(1, Ordering::AcqRel);
                tokio::time::sleep(Duration::from_millis(40)).await;
            })
        });
        let svc = Arc::new(
            FederationService::new(
                storage,
                aead,
                clock,
                FederationServiceConfig::default(),
                Some(trigger),
            )
            .with_serving_view_loader(Arc::new(|| {
                Arc::new(PrincipalView::for_tests(
                    "unrelated",
                    true,
                    Vec::new(),
                    Vec::new(),
                    std::collections::HashMap::new(),
                ))
            })),
        );

        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..6 {
            let s = Arc::clone(&svc);
            tasks.spawn(async move { s.ensure_serving_view_ready("missing-p", "missing-k").await });
        }
        while let Some(res) = tasks.join_next().await {
            let err = res.unwrap().unwrap_err();
            assert_eq!(err.status_code(), StatusCode::SERVICE_UNAVAILABLE);
        }
        assert_eq!(
            reconcile_calls.load(Ordering::Acquire),
            1,
            "failed in-flight reconcile must not chain retries for coalesced waiters"
        );
    }

    #[test]
    fn restore_unflushed_suppressed_preserves_total_count() {
        let guard = ExchangeRejectionGuard::new(Duration::ZERO);
        guard.record_suppressed(3);
        guard.restore_unflushed_suppressed(3, 1);
        assert_eq!(guard.suppressed_audit_count.load(Ordering::Relaxed), 7);
    }

    #[tokio::test]
    async fn exchange_expiry_rechecked_after_prepared_audit_and_outcome_audit_is_nonblocking() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open_sqlite_for_fed_tests(&dir).await;
        let aead = Arc::new(AeadService::from_master_key([0x26; 32]));
        let (pkcs8, jwks) = p256_key_and_jwks("idp-k1");
        let issuer = storage
            .create_federation_issuer(
                cc_lb_storage_api::FederationIssuerCreate {
                    id: Some("iss-1".to_owned()),
                    name: "iss-1".to_owned(),
                    issuer_url: "https://idp.example.com".to_owned(),
                    jwks_uri: None,
                    inline_jwks: Some(jwks),
                    proxy_header: None,
                    fallback_subject_claim: None,
                    audiences: vec!["cc-lb".to_owned()],
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();
        storage
            .create_federation_rule(
                cc_lb_storage_api::FederationRuleCreate {
                    id: Some("rule-1".to_owned()),
                    issuer_id: issuer.id.clone(),
                    name: "jit".to_owned(),
                    match_claims: FederationMatchClaims::default(),
                    mapping_mode: FederationMappingMode::JitHuman,
                    target_principal_id: None,
                    jit_template: Some(cc_lb_storage_api::FederationJitTemplate::default()),
                    token_ttl_secs: 900,
                    enabled: true,
                    seeded_by_config: false,
                },
                1_700_000_000,
            )
            .await
            .unwrap();

        // Case A: Clock advances across the prepared audit write -> post-await check rejects instead of returning 200.
        let clock_a = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_700_000_000));
        let hook_a: AuditHook = Arc::new({
            let clock = clock_a.clone();
            move |action| {
                let clock = clock.clone();
                let is_prepared = action == "federation_token_exchange_prepared";
                Box::pin(async move {
                    if is_prepared {
                        clock.advance_secs(35);
                    }
                })
            }
        });
        let svc_a = FederationService::new(
            Arc::clone(&storage),
            Arc::clone(&aead),
            clock_a.clone(),
            FederationServiceConfig::default(),
            None,
        )
        .with_reject_delay(Duration::ZERO)
        .with_audit_hook(hook_a);

        let short_assertion = sign_test_oidc_jwt(
            "idp-k1",
            "https://idp.example.com",
            "cc-lb",
            "alice",
            1_700_000_030,
            &pkcs8,
        );
        let err = svc_a
            .exchange_jwt_bearer(JWT_BEARER_GRANT_TYPE, &short_assertion, None, None, None)
            .await
            .unwrap_err();
        assert_eq!(err.status_code(), StatusCode::BAD_REQUEST);
        assert_eq!(err.oauth_error_code(), "invalid_grant");

        let audits_a = storage
            .query_recent_audit(
                cc_lb_storage_api::AuditQueryScope::All,
                0,
                u64::MAX,
                20,
                true,
            )
            .await
            .unwrap();
        let prep_id_a = audits_a
            .iter()
            .find(|a| a.admin_action.as_deref() == Some("federation_token_exchange_prepared"))
            .expect("prepared audit must be recorded")
            .request_id
            .clone();
        assert!(
            audits_a.iter().any(|a| {
                a.request_id == prep_id_a
                    && a.admin_action.as_deref() == Some("federation_token_exchange_denied")
            }),
            "post-prepared expiry denial must share request_id with prepared audit"
        );
        assert!(
            !audits_a
                .iter()
                .any(|a| a.admin_action.as_deref() == Some("federation_token_exchange")),
            "expired exchange must not record issued outcome audit"
        );

        // Case B: Blocking the background outcome audit must NOT block returning the token,
        // and once unblocked the correlated outcome audit is persisted with matching request_id.
        let clock_b = Arc::new(cc_lb_clock::TestClock::new_at_secs(1_700_000_000));
        let outcome_started = Arc::new(tokio::sync::Notify::new());
        let outcome_release = Arc::new(tokio::sync::Notify::new());
        let hook_b: AuditHook = Arc::new({
            let clock = clock_b.clone();
            let started = Arc::clone(&outcome_started);
            let release = Arc::clone(&outcome_release);
            move |action| {
                let clock = clock.clone();
                let started = Arc::clone(&started);
                let release = Arc::clone(&release);
                let is_outcome = action == "federation_token_exchange";
                Box::pin(async move {
                    if is_outcome {
                        started.notify_one();
                        release.notified().await;
                        clock.advance_secs(500);
                    }
                })
            }
        });
        let svc_b = Arc::new(
            FederationService::new(
                Arc::clone(&storage),
                aead,
                clock_b.clone(),
                FederationServiceConfig::default(),
                None,
            )
            .with_reject_delay(Duration::ZERO)
            .with_audit_hook(hook_b),
        );

        let valid_assertion = sign_test_oidc_jwt(
            "idp-k1",
            "https://idp.example.com",
            "cc-lb",
            "bob",
            1_700_000_400,
            &pkcs8,
        );
        let resp = tokio::time::timeout(
            Duration::from_secs(2),
            svc_b.exchange_jwt_bearer(JWT_BEARER_GRANT_TYPE, &valid_assertion, None, None, None),
        )
        .await
        .expect("token return must not await background outcome audit")
        .expect("valid assertion must issue token");
        assert_eq!(resp.expires_in, 400);

        outcome_started.notified().await;
        let drain_task = tokio::spawn({
            let svc = Arc::clone(&svc_b);
            async move { svc.drain_outcome_audits(Duration::from_secs(2)).await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !drain_task.is_finished(),
            "drain_outcome_audits must wait for inflight background outcome audit tasks"
        );
        outcome_release.notify_one();
        assert!(
            drain_task.await.unwrap(),
            "drain_outcome_audits must complete cleanly once outcome audit finishes"
        );

        let audits_b = storage
            .query_recent_audit(
                cc_lb_storage_api::AuditQueryScope::All,
                0,
                u64::MAX,
                20,
                true,
            )
            .await
            .unwrap();
        let prep_b = audits_b
            .iter()
            .find(|a| {
                a.admin_action.as_deref() == Some("federation_token_exchange_prepared")
                    && a.actor_subject.as_deref() == Some("bob")
            })
            .expect("prepared audit for bob must be persisted");
        assert!(
            audits_b.iter().any(|a| {
                a.request_id == prep_b.request_id
                    && a.admin_action.as_deref() == Some("federation_token_exchange")
            }),
            "drain_outcome_audits must flush correlated outcome audit before returning"
        );

        // Case C: Once drain_outcome_audits has started/returned, outcome admission stays closed so
        // late exchanges cannot spawn untracked outcome tasks, and drops are counted cleanly.
        let late_assertion = sign_test_oidc_jwt(
            "idp-k1",
            "https://idp.example.com",
            "cc-lb",
            "carol",
            1_700_000_900,
            &pkcs8,
        );
        let late_resp = svc_b
            .exchange_jwt_bearer(JWT_BEARER_GRANT_TYPE, &late_assertion, None, None, None)
            .await
            .expect("late exchange after drain still returns token cleanly");
        assert!(late_resp.expires_in > 0);
        assert_eq!(
            svc_b
                .outcome_audits_dropped_shutting_down
                .load(Ordering::Relaxed),
            1,
            "late exchange after drain must report outcome audit drop with reason=shutting_down"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        let audits_c = storage
            .query_recent_audit(
                cc_lb_storage_api::AuditQueryScope::All,
                0,
                u64::MAX,
                30,
                true,
            )
            .await
            .unwrap();
        assert!(
            audits_c.iter().any(|a| {
                a.admin_action.as_deref() == Some("federation_token_exchange_prepared")
                    && a.actor_subject.as_deref() == Some("carol")
            }),
            "prepared audit must still be recorded synchronously for late exchange"
        );
        assert!(
            !audits_c.iter().any(|a| {
                a.admin_action.as_deref() == Some("federation_token_exchange")
                    && a.actor_subject.as_deref() == Some("carol")
            }),
            "outcome audit admission must remain closed after drain_outcome_audits"
        );
    }

    #[test]
    fn jit_principal_name_uses_clean_email_default_and_respects_sources() {
        assert_eq!(
            jit_principal_name(
                None,
                FederationJitNameSource::Email,
                "https://runbear.cloudflareaccess.com",
                "sub-123",
                Some("Isac@Runbear.IO"),
            ),
            "isac@runbear.io"
        );
        assert_eq!(
            jit_principal_name(
                None,
                FederationJitNameSource::Email,
                "https://runbear.cloudflareaccess.com",
                "sub-123",
                Some("alice+dev@example.com"),
            ),
            "alice+dev@example.com"
        );
        assert_eq!(
            jit_principal_name(
                None,
                FederationJitNameSource::Email,
                "https://accounts.google.com",
                "Repo:Org/App:Ref:Main",
                None,
            ),
            "repo-org-app-ref-main"
        );
        assert_eq!(
            jit_principal_name(
                None,
                FederationJitNameSource::EmailLocal,
                "https://runbear.cloudflareaccess.com",
                "sub-123",
                Some("Isac@Runbear.IO"),
            ),
            "isac"
        );
        assert_eq!(
            jit_principal_name(
                Some("warp-"),
                FederationJitNameSource::EmailLocal,
                "https://runbear.cloudflareaccess.com",
                "sub-123",
                Some("Isac@Runbear.IO"),
            ),
            "warp-isac"
        );
        assert_eq!(
            jit_principal_name(
                Some("warp-"),
                FederationJitNameSource::Email,
                "https://runbear.cloudflareaccess.com",
                "sub-123",
                Some("Isac@Runbear.IO"),
            ),
            "warp-isac@runbear.io"
        );
        assert_eq!(
            jit_principal_name(
                None,
                FederationJitNameSource::Sub,
                "https://runbear.cloudflareaccess.com",
                "User-Sub-42",
                Some("Isac@Runbear.IO"),
            ),
            "user-sub-42"
        );
        assert_eq!(
            jit_principal_name(
                None,
                FederationJitNameSource::Email,
                "https://idp.example.com",
                "sub-admin",
                Some("system.admin@example.com"),
            ),
            "user-system.admin@example.com"
        );
        let fallback = jit_principal_name(
            None,
            FederationJitNameSource::Email,
            "https://idp.example.com",
            "---",
            None,
        );
        assert!(fallback.starts_with("user-") && fallback.len() == 13);

        let uuid_sub = "550e8400-e29b-41d4-a716-446655440000";
        let uuid_guarded = jit_principal_name(
            None,
            FederationJitNameSource::Sub,
            "https://idp.example.com",
            uuid_sub,
            None,
        );
        assert_eq!(uuid_guarded, format!("user-{uuid_sub}"));
        assert!(Uuid::parse_str(&uuid_guarded).is_err());

        let long_prefix = "p".repeat(128);
        let with_long_prefix = jit_principal_name(
            Some(&long_prefix),
            FederationJitNameSource::Email,
            "https://idp.example.com",
            "sub-long-prefix",
            Some("alice@runbear.io"),
        );
        assert!(with_long_prefix.len() <= 128);
        assert_eq!(
            with_long_prefix,
            format!("{}-alice@runbear.io", "p".repeat(32))
        );

        let dot_boundary_domain = format!("{}.{}", "a".repeat(100), "b".repeat(40));
        let long_email = format!("alice+team@{dot_boundary_domain}");
        let truncated_email = jit_principal_name(
            None,
            FederationJitNameSource::Email,
            "https://idp.example.com",
            "sub-long-email",
            Some(&long_email),
        );
        assert!(truncated_email.len() <= 128);
        assert!(truncated_email.starts_with("alice+team@"));
        assert!(!truncated_email.ends_with('.'));
        assert!(!truncated_email.ends_with('-'));
        assert!(
            truncated_email
                .rsplit_once('-')
                .is_some_and(|(head, h)| !head.ends_with(['.', '-']) && h.len() == 8),
            "truncated long email must retain identifiable head + 8hex suffix, got {truncated_email}"
        );
    }
}
