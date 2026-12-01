use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use cc_lb_aead::AeadService;
use cc_lb_clock::{ClockHandle, unix_secs};
use cc_lb_oidc::{
    FEDERATED_AUTH_KIND, FederatedAccessClaims, FederatedSigningKeyPair, FederatedTokenError,
    JwksCache, JwksFetchPolicy, JwksSource, MAX_COMPACT_JWT_BYTES, OidcVerificationConfig,
    OidcVerificationError, OidcVerifier, VerifiedOidcClaims,
};
use cc_lb_storage_api::{
    AuditEntry, FederationMappingMode, FederationMatchClaims, FederationRuleRecord,
    FederationSigningKeyCreate, MAX_FEDERATED_TOKEN_TTL_SECS, PrincipalCreate, PrincipalKind,
    PrincipalStore, SigningKeyStatus, Storage, StorageError,
};
use dashmap::DashMap;
use http::StatusCode;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

pub const DEFAULT_FEDERATED_TOKEN_ISSUER: &str = "cc-lb";
pub const JWT_BEARER_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
pub const MAX_TOKEN_EXCHANGE_BODY_BYTES: usize = 32 * 1024;
const MAX_PEEK_PAYLOAD_BYTES: usize = 16 * 1024;

const RATE_LIMIT_BURST: f64 = 20.0;
const RATE_LIMIT_REFILL_PER_SEC: f64 = 1.0;
const MAX_TRACKED_RATE_LIMIT_IPS: usize = 4_096;
const STALE_BUCKET_TTL: Duration = Duration::from_secs(120);

pub type ReconcileCallback =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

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
            Self::InvalidRequest(_) => "invalid_request",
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
            Self::InvalidRequest(msg) | Self::InvalidGrant(msg) | Self::AccessDenied(msg) => msg,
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
            Self::InvalidRequest(_) => "invalid_request",
            Self::InvalidGrant(_) => "invalid_grant",
            Self::AccessDenied(_) => "access_denied",
            Self::TemporarilyUnavailable(_) => "temporarily_unavailable",
        }
    }
}

pub fn signing_key_aad(kid: &str) -> Vec<u8> {
    format!("cc-lb:federation-signing-key:v1:{kid}").into_bytes()
}

pub fn encrypt_signing_key_pkcs8(
    aead: &AeadService,
    kid: &str,
    pkcs8_bytes: &[u8],
) -> Result<String, cc_lb_aead::AeadError> {
    let encrypted = aead.encrypt(pkcs8_bytes, &signing_key_aad(kid))?;
    Ok(URL_SAFE_NO_PAD.encode(encrypted))
}

pub fn decrypt_signing_key_pkcs8(
    aead: &AeadService,
    kid: &str,
    ciphertext_b64: &str,
) -> Result<FederatedSigningKeyPair, &'static str> {
    let raw_cipher = URL_SAFE_NO_PAD
        .decode(ciphertext_b64)
        .map_err(|_| "invalid ciphertext base64 encoding")?;
    let pkcs8 = Zeroizing::new(
        aead.decrypt(&raw_cipher, &signing_key_aad(kid))
            .map_err(|_| "signing key AEAD decryption failed")?,
    );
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

pub struct FederationService {
    storage: Arc<dyn Storage>,
    aead: Arc<AeadService>,
    clock: ClockHandle,
    config: RwLock<FederationServiceConfig>,
    jwks_caches: DashMap<(String, u64), Arc<JwksCache>>,
    active_signing_key: RwLock<Option<Arc<FederatedSigningKeyPair>>>,
    rate_limiter: ExchangeRateLimiter,
    reconcile_trigger: Option<ReconcileCallback>,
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
            active_signing_key: RwLock::new(None),
            rate_limiter: ExchangeRateLimiter::default(),
            reconcile_trigger,
        }
    }

    pub fn update_config(&self, config: FederationServiceConfig) {
        let mut guard = self.config.write();
        if guard.allow_loopback_jwks_http != config.allow_loopback_jwks_http {
            self.jwks_caches.clear();
        }
        *guard = config;
    }

    pub async fn exchange_jwt_bearer(
        &self,
        grant_type: &str,
        assertion: &str,
        issuer_hint: Option<&str>,
        peer_ip: Option<IpAddr>,
    ) -> Result<TokenExchangeResponse, TokenExchangeError> {
        let config = self.config.read().clone();
        if !config.enabled {
            return Err(self.record_failure(TokenExchangeError::Disabled, None, None));
        }

        if let Err(retry_after_secs) = self.rate_limiter.check_and_consume(peer_ip) {
            return Err(self.record_failure(
                TokenExchangeError::RateLimited { retry_after_secs },
                None,
                None,
            ));
        }

        if grant_type != JWT_BEARER_GRANT_TYPE {
            return Err(self.record_failure(TokenExchangeError::UnsupportedGrantType, None, None));
        }

        if assertion.trim().is_empty() || assertion.len() > MAX_COMPACT_JWT_BYTES {
            return Err(self.record_failure(
                TokenExchangeError::InvalidRequest("invalid assertion size or format"),
                None,
                None,
            ));
        }

        let unverified_iss = match peek_unverified_issuer(assertion) {
            Ok(iss) => iss,
            Err(err) => return Err(self.record_failure(err, None, None)),
        };
        if let Some(hint) = issuer_hint
            && hint != unverified_iss
        {
            return Err(self.record_failure(
                TokenExchangeError::InvalidGrant("issuer hint does not match assertion iss"),
                Some(&unverified_iss),
                None,
            ));
        }

        let issuer = match self
            .storage
            .get_federation_issuer_by_url(&unverified_iss)
            .await
        {
            Ok(Some(issuer)) if issuer.enabled => issuer,
            Ok(_) => {
                return Err(self.record_failure(
                    TokenExchangeError::InvalidGrant("unknown or disabled federation issuer"),
                    Some(&unverified_iss),
                    None,
                ));
            }
            Err(err) => {
                tracing::warn!(%err, "failed to load federation issuer");
                return Err(self.record_failure(
                    TokenExchangeError::TemporarilyUnavailable("federation storage unavailable"),
                    Some(&unverified_iss),
                    None,
                ));
            }
        };

        let cache = self.jwks_cache_for_issuer(&issuer, config.allow_loopback_jwks_http);

        let verifier = OidcVerifier::new(
            OidcVerificationConfig::new(issuer.issuer_url.clone(), issuer.audiences.clone()),
            cache,
        );
        let now_secs = unix_secs(self.clock.now());
        let claims = match verifier
            .verify_with_clock(assertion, || Some(now_secs))
            .await
        {
            Ok(claims) => claims,
            Err(OidcVerificationError::InvalidToken) => {
                return Err(self.record_failure(
                    TokenExchangeError::InvalidGrant("invalid OIDC assertion"),
                    Some(&issuer.issuer_url),
                    Some(&issuer.id),
                ));
            }
            Err(OidcVerificationError::JwksUnavailable) => {
                return Err(self.record_failure(
                    TokenExchangeError::TemporarilyUnavailable("issuer JWKS unavailable"),
                    Some(&issuer.issuer_url),
                    Some(&issuer.id),
                ));
            }
        };

        let rules = match self.storage.list_federation_rules(Some(&issuer.id)).await {
            Ok(rules) => rules,
            Err(err) => {
                tracing::warn!(%err, issuer_id = %issuer.id, "failed to list federation rules");
                return Err(self.record_failure(
                    TokenExchangeError::TemporarilyUnavailable("federation storage unavailable"),
                    Some(&issuer.issuer_url),
                    Some(&issuer.id),
                ));
            }
        };

        let Some(matched_rule) = select_matching_rule(&rules, &claims) else {
            self.append_exchange_audit(
                now_secs,
                "",
                &issuer.issuer_url,
                &claims.sub,
                claims.email.as_deref(),
                StatusCode::FORBIDDEN,
                json!({
                    "issuer_id": issuer.id,
                    "outcome": "no_matching_rule",
                }),
            )
            .await;
            return Err(self.record_failure(
                TokenExchangeError::AccessDenied("no federation rule matched assertion claims"),
                Some(&issuer.issuer_url),
                Some(&issuer.id),
            ));
        };

        let (principal, created_new_principal) = match self
            .resolve_principal(&issuer.issuer_url, matched_rule, &claims, now_secs)
            .await
        {
            Ok(resolved) => resolved,
            Err(err) => {
                self.append_exchange_audit(
                    now_secs,
                    "",
                    &issuer.issuer_url,
                    &claims.sub,
                    claims.email.as_deref(),
                    err.status_code(),
                    json!({
                        "issuer_id": issuer.id,
                        "rule_id": matched_rule.id,
                        "outcome": err.outcome_label(),
                    }),
                )
                .await;
                return Err(self.record_failure(err, Some(&issuer.issuer_url), Some(&issuer.id)));
            }
        };

        let (signing_key, created_new_key) = match self.ensure_active_signing_key(now_secs).await {
            Ok(key) => key,
            Err(err) => {
                return Err(self.record_failure(err, Some(&issuer.issuer_url), Some(&issuer.id)));
            }
        };

        if (created_new_principal || created_new_key)
            && let Some(trigger) = self.reconcile_trigger.as_ref()
        {
            trigger().await;
        }

        let ttl_secs = matched_rule
            .token_ttl_secs
            .clamp(1, MAX_FEDERATED_TOKEN_TTL_SECS);
        let jti = Uuid::now_v7().to_string();
        let access_claims = FederatedAccessClaims {
            iss: config.token_issuer,
            sub: principal.id.to_string(),
            jti: jti.clone(),
            iat: now_secs,
            exp: now_secs.saturating_add(ttl_secs),
            auth_kind: FEDERATED_AUTH_KIND.to_owned(),
            rule_id: matched_rule.id.clone(),
            authority: issuer.issuer_url.clone(),
            ext_sub: claims.sub.clone(),
        };
        let access_token = match signing_key.sign(&access_claims) {
            Ok(token) => token,
            Err(FederatedTokenError::SigningFailed | _) => {
                return Err(self.record_failure(
                    TokenExchangeError::TemporarilyUnavailable("token signing failed"),
                    Some(&issuer.issuer_url),
                    Some(&issuer.id),
                ));
            }
        };

        let principal_id_str = principal.id.to_string();
        self.append_exchange_audit(
            now_secs,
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
                "expires_in": ttl_secs,
                "outcome": "issued",
            }),
        )
        .await;
        metrics::counter!("cclb_federation_exchange_total", "outcome" => "issued").increment(1);

        Ok(TokenExchangeResponse {
            access_token,
            token_type: "Bearer",
            expires_in: ttl_secs,
        })
    }

    fn record_failure(
        &self,
        err: TokenExchangeError,
        issuer_url: Option<&str>,
        issuer_id: Option<&str>,
    ) -> TokenExchangeError {
        metrics::counter!(
            "cclb_federation_exchange_total",
            "outcome" => err.outcome_label(),
        )
        .increment(1);
        tracing::debug!(
            outcome = err.outcome_label(),
            issuer_url = issuer_url.unwrap_or(""),
            issuer_id = issuer_id.unwrap_or(""),
            "federation token exchange rejected"
        );
        err
    }

    fn jwks_cache_for_issuer(
        &self,
        issuer: &cc_lb_storage_api::FederationIssuerRecord,
        allow_loopback_http: bool,
    ) -> Arc<JwksCache> {
        let key = (issuer.id.clone(), issuer.revision);
        if let Some(existing) = self.jwks_caches.get(&key) {
            return Arc::clone(existing.value());
        }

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
        let cache = Arc::new(JwksCache::with_source_and_policy(source, policy));
        self.jwks_caches
            .retain(|(id, rev), _| !(id == &issuer.id && *rev != issuer.revision));
        self.jwks_caches.insert(key, Arc::clone(&cache));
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
                let template = rule.jit_template.clone().unwrap_or_default();
                let name = jit_principal_name(
                    template.name_prefix.as_deref(),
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
    async fn append_exchange_audit(
        &self,
        ts: u64,
        principal_id: &str,
        authority: &str,
        subject: &str,
        email: Option<&str>,
        status: StatusCode,
        payload: Value,
    ) {
        let entry = AuditEntry {
            ts,
            request_id: Uuid::now_v7().to_string(),
            principal_id: principal_id.to_owned(),
            route: "/v1/oauth/token".to_owned(),
            upstream: "federation".to_owned(),
            status: status.as_u16(),
            input_tokens: Some(0),
            output_tokens: Some(0),
            duration_ms: 0,
            api_key_id: if principal_id.is_empty() {
                None
            } else {
                Some(format!("fed:{principal_id}"))
            },
            admin_action: Some("federation_token_exchange".to_owned()),
            actor: Some(email.unwrap_or(subject).to_owned()),
            actor_authority: Some(authority.to_owned()),
            actor_subject: Some(subject.to_owned()),
            actor_kind: Some("federated_oidc".to_owned()),
            actor_email: email.map(str::to_owned),
            payload: Some(payload),
            ..Default::default()
        };
        if let Err(err) = self.storage.append_audit(&entry).await {
            tracing::warn!(%err, "failed to record federation token exchange audit event");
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

pub fn select_matching_rule<'a>(
    rules: &'a [FederationRuleRecord],
    claims: &VerifiedOidcClaims,
) -> Option<&'a FederationRuleRecord> {
    rules
        .iter()
        .filter(|rule| rule.enabled)
        .find(|rule| matches_rule(claims, &rule.match_claims))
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
    if (m.email.is_some() || m.email_domain.is_some())
        && !m.allow_unverified_email
        && claims.email_verified != Some(true)
    {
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
            .and_then(|email| email.split_once('@'))
            .is_some_and(|(_, domain)| domain.eq_ignore_ascii_case(expected_domain))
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

fn jit_principal_name(
    name_prefix: Option<&str>,
    authority: &str,
    sub: &str,
    email: Option<&str>,
) -> String {
    let prefix = name_prefix
        .map(sanitize_name_fragment)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "fed".to_owned());
    let local = email
        .and_then(|e| e.split_once('@').map(|(u, _)| u))
        .unwrap_or(sub);
    let sanitized_local = sanitize_name_fragment(local);
    let hash = Sha256::digest(format!("{authority}\0{sub}").as_bytes());
    let mut suffix = String::with_capacity(8);
    for byte in &hash[..4] {
        use std::fmt::Write as _;
        let _ = write!(&mut suffix, "{byte:02x}");
    }
    let stem = if sanitized_local.is_empty() {
        format!("{prefix}-{suffix}")
    } else {
        format!("{prefix}-{sanitized_local}-{suffix}")
    };
    stem.chars().take(63).collect()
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
            exp: 2_000_000_000,
            nbf: None,
            iat: Some(1_900_000_000),
            email: Some("Alice@Example.COM".to_owned()),
            email_verified: Some(true),
            groups: vec!["eng".to_owned(), "platform".to_owned()],
            raw_claims: json!({
                "hd": "example.com",
                "org_id": 42,
                "active": true
            }),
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
}
