#![forbid(unsafe_code)]

mod single_flight;

use std::fmt;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use cc_lb_aead::{ACCESS_TOKEN_EXPIRY_SKEW_SECS, AeadService, OAuthTokenBundle};
use cc_lb_clock::{Clock, ClockHandle, unix_secs};
use cc_lb_domain::Upstream;
use cc_lb_signers::strip_provider_credential_headers;
use cc_lb_storage_api::{StorageError, UpstreamRecord, UpstreamStatusUpdate, UpstreamStore};
use cc_lb_upstream::{
    ApiKeyAwareSignerFactory, RetryDecision, ShapedRequest, SignedRequest, Signer, SignerError,
    SignerFactory, SigningCapability, UpstreamError,
};
use http::HeaderMap;
use http::header::{AUTHORIZATION, HeaderValue};
use secrecy::{ExposeSecret, SecretString};
use uuid::Uuid;

const ANTHROPIC_OAUTH_BETA: &str = "oauth-2025-04-20";
const ANTHROPIC_CLAUDE_CODE_BETA: &str = "claude-code-20250219";
/// `last_apply_error` for a credential rejected with HTTP 401;
/// `refresh_requires_reconnect` treats it as reconnect-required.
const REJECTED_STATUS_401_REASON: &str = "status_401";

#[derive(Clone)]
pub struct AnthropicOAuthCachedState {
    pub upstream_id: Uuid,
    pub access_token: SecretString,
    pub expires_at_unix_secs: u64,
    pub refresh_due_at_unix_secs: u64,
    pub never_refresh: bool,
    pub oauth_token_generation: u64,
    pub spec_revision: u64,
    pub enabled: bool,
    pub deleted: bool,
    pub requires_reconnect: bool,
}

pub type SharedAnthropicOAuthState = Arc<RwLock<AnthropicOAuthCachedState>>;

pub use single_flight::{
    ForcedRefreshGenerations, RefreshLocks, RefreshSlot, lock_for, new_forced_refresh_generations,
    new_refresh_locks,
};
#[derive(Debug, thiserror::Error)]
pub enum LazyRefreshError {
    #[error("refresh failed: {reason}")]
    Failed { reason: String },
}

#[async_trait]
pub trait LazyRefreshHandle: Send + Sync {
    async fn refresh_one(&self, upstream_id: Uuid) -> Result<(), LazyRefreshError>;

    async fn enqueue_only(&self, upstream_id: Uuid) -> Result<(), LazyRefreshError> {
        self.refresh_one(upstream_id).await
    }
}

pub trait LazyRefreshConfigurable: SignerFactory + Clone {
    fn with_lazy_refresh(
        &self,
        refresh_handle: Arc<dyn LazyRefreshHandle>,
        upstream_id: Uuid,
        refresh_locks: RefreshLocks,
    ) -> Self;

    fn with_forced_generations(&self, _forced_generations: ForcedRefreshGenerations) -> Self {
        self.clone()
    }
}

#[derive(Clone)]
pub struct AnthropicOAuthSignerFactoryWithLazyRefresh<Inner: LazyRefreshConfigurable + Clone> {
    inner: Inner,
    refresh_handle: Arc<dyn LazyRefreshHandle>,
    refresh_locks: RefreshLocks,
    forced_generations: ForcedRefreshGenerations,
    upstream_id: Uuid,
}

impl<Inner> AnthropicOAuthSignerFactoryWithLazyRefresh<Inner>
where
    Inner: LazyRefreshConfigurable + Clone,
{
    pub fn new(
        inner: Inner,
        refresh_handle: Arc<dyn LazyRefreshHandle>,
        upstream_id: Uuid,
    ) -> Self {
        Self {
            inner,
            refresh_handle,
            refresh_locks: new_refresh_locks(),
            forced_generations: new_forced_refresh_generations(),
            upstream_id,
        }
    }

    #[must_use]
    pub fn with_shared_refresh_state(
        mut self,
        refresh_locks: RefreshLocks,
        forced_generations: ForcedRefreshGenerations,
    ) -> Self {
        self.refresh_locks = refresh_locks;
        self.forced_generations = forced_generations;
        self
    }
}

impl<Inner> fmt::Debug for AnthropicOAuthSignerFactoryWithLazyRefresh<Inner>
where
    Inner: LazyRefreshConfigurable + Clone + fmt::Debug,
{
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AnthropicOAuthSignerFactoryWithLazyRefresh")
            .field("inner", &self.inner)
            .field("refresh_handle", &"LazyRefreshHandle")
            .field("refresh_locks", &"RefreshLocks")
            .field("upstream_id", &self.upstream_id)
            .finish()
    }
}

#[async_trait]
impl<Inner> SignerFactory for AnthropicOAuthSignerFactoryWithLazyRefresh<Inner>
where
    Inner: LazyRefreshConfigurable + Clone + Send + Sync + 'static,
{
    async fn build(&self, upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        let inner = self
            .inner
            .with_lazy_refresh(
                self.refresh_handle.clone(),
                self.upstream_id,
                self.refresh_locks.clone(),
            )
            .with_forced_generations(self.forced_generations.clone());
        match inner.build(upstream).await {
            Ok(signer) => Ok(Arc::new(LazyRefreshSigner {
                signer: RwLock::new(signer),
                inner,
                refresh_handle: self.refresh_handle.clone(),
                refresh_locks: self.refresh_locks.clone(),
                upstream_id: self.upstream_id,
                upstream: upstream.clone(),
            })),
            Err(original @ SignerError::ExpiredToken { .. }) => {
                match refresh_or_rebuild_signer(
                    &self.refresh_locks,
                    &self.refresh_handle,
                    &inner,
                    upstream,
                    self.upstream_id,
                )
                .await
                {
                    Ok(signer) => Ok(Arc::new(LazyRefreshSigner {
                        signer: RwLock::new(signer),
                        inner,
                        refresh_handle: self.refresh_handle.clone(),
                        refresh_locks: self.refresh_locks.clone(),
                        upstream_id: self.upstream_id,
                        upstream: upstream.clone(),
                    })),
                    Err(SignerError::ExpiredToken { .. }) => Err(original),
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        }
    }
}

struct LazyRefreshSigner<Inner: LazyRefreshConfigurable + Clone> {
    signer: RwLock<Arc<dyn Signer>>,
    inner: Inner,
    refresh_handle: Arc<dyn LazyRefreshHandle>,
    refresh_locks: RefreshLocks,
    upstream_id: Uuid,
    upstream: Upstream,
}

impl<Inner: LazyRefreshConfigurable + Clone> LazyRefreshSigner<Inner> {
    fn current_signer(&self) -> Arc<dyn Signer> {
        self.signer
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn set_signer(&self, signer: Arc<dyn Signer>) {
        *self
            .signer
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = signer;
    }
}

impl<Inner> fmt::Debug for LazyRefreshSigner<Inner>
where
    Inner: LazyRefreshConfigurable + Clone,
{
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LazyRefreshSigner")
            .field("signer", &"Signer")
            .field("refresh_handle", &"LazyRefreshHandle")
            .field("refresh_locks", &"RefreshLocks")
            .field("upstream_id", &self.upstream_id)
            .finish()
    }
}

#[async_trait]
impl<Inner> Signer for LazyRefreshSigner<Inner>
where
    Inner: LazyRefreshConfigurable + Clone + Send + Sync + 'static,
{
    async fn sign(
        &self,
        shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        let retry_shape = shaped.clone();
        let current = self.current_signer();
        match current.sign(shaped, capability).await {
            Ok(signed) => Ok(signed),
            Err(SignerError::ExpiredToken { .. }) => {
                let upstream_key = self.upstream_id.to_string();
                let requested_at = std::time::Instant::now();
                let lock = single_flight::lock_for(&self.refresh_locks, "upstream", &upstream_key);
                let mut slot = lock.lock().await;

                match self.inner.build(&self.upstream).await {
                    Ok(rebuilt) => match rebuilt.sign(retry_shape.clone(), capability).await {
                        Ok(signed) => {
                            self.set_signer(rebuilt);
                            return Ok(signed);
                        }
                        Err(SignerError::ExpiredToken { .. }) => {}
                        Err(error) => return Err(error),
                    },
                    Err(SignerError::ExpiredToken { .. }) => {}
                    Err(error) => return Err(error),
                }

                if let Err(refresh_error) = slot
                    .refresh(
                        requested_at,
                        self.refresh_handle.refresh_one(self.upstream_id),
                    )
                    .await
                {
                    tracing::warn!(
                        upstream_id = %self.upstream_id,
                        reason = %refresh_error,
                        "lazy OAuth refresh failed after token expiry"
                    );
                    return Err(match refresh_error {
                        LazyRefreshError::Failed { reason } => SignerError::ExpiredToken { reason },
                    });
                }

                let refreshed = self.inner.build(&self.upstream).await?;
                self.set_signer(refreshed.clone());
                refreshed.sign(retry_shape, capability).await
            }
            Err(error) => Err(error),
        }
    }

    async fn on_unauthorized(&self, err: &UpstreamError) -> RetryDecision {
        self.current_signer().on_unauthorized(err).await
    }

    async fn on_retry_unauthorized(&self, err: &UpstreamError) {
        self.current_signer().on_retry_unauthorized(err).await;
    }

    fn scrub_secrets<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        self.current_signer().scrub_secrets(text)
    }
}

async fn refresh_or_rebuild_signer<Inner: LazyRefreshConfigurable + Clone>(
    refresh_locks: &RefreshLocks,
    refresh_handle: &Arc<dyn LazyRefreshHandle>,
    inner: &Inner,
    upstream: &Upstream,
    upstream_id: Uuid,
) -> Result<Arc<dyn Signer>, SignerError> {
    let upstream_key = upstream_id.to_string();
    let requested_at = std::time::Instant::now();
    let lock = single_flight::lock_for(refresh_locks, "upstream", &upstream_key);
    let mut slot = lock.lock().await;
    // Re-check storage/builder under the per-upstream singleflight mutex before
    // calling refresh_one so concurrent waiters reuse request #1's new token.
    match inner.build(upstream).await {
        Ok(signer) => return Ok(signer),
        Err(SignerError::ExpiredToken { .. }) => {}
        Err(error) => return Err(error),
    }
    if let Err(refresh_error) = slot
        .refresh(requested_at, refresh_handle.refresh_one(upstream_id))
        .await
    {
        tracing::warn!(
            upstream_id = %upstream_id,
            reason = %refresh_error,
            "lazy OAuth refresh failed after token expiry"
        );
        return Err(match refresh_error {
            LazyRefreshError::Failed { reason } => SignerError::ExpiredToken { reason },
        });
    }
    inner.build(upstream).await
}

#[derive(Clone)]
pub struct AnthropicOAuthSignerFactory {
    store: Arc<dyn UpstreamStore>,
    aead: Arc<AeadService>,
    clock: ClockHandle,
    upstream_name: String,
    refresh_handle: Option<Arc<dyn LazyRefreshHandle>>,
    refresh_locks: RefreshLocks,
    forced_generations: ForcedRefreshGenerations,
    refresh_upstream_id: Option<Uuid>,
    allow_disabled_upstream: bool,
    cached_state: Option<SharedAnthropicOAuthState>,
}

impl AnthropicOAuthSignerFactory {
    pub fn for_upstream_name(
        store: Arc<dyn UpstreamStore>,
        aead: Arc<AeadService>,
        upstream_name: impl Into<String>,
        clock: ClockHandle,
    ) -> Self {
        Self {
            aead,
            store,
            clock,
            upstream_name: upstream_name.into(),
            refresh_handle: None,
            refresh_locks: new_refresh_locks(),
            forced_generations: new_forced_refresh_generations(),
            refresh_upstream_id: None,
            allow_disabled_upstream: false,
            cached_state: None,
        }
    }

    #[must_use]
    pub fn with_cached_state(mut self, cached_state: SharedAnthropicOAuthState) -> Self {
        self.cached_state = Some(cached_state);
        self
    }

    #[must_use]
    pub fn allow_disabled_upstream(mut self, allow: bool) -> Self {
        self.allow_disabled_upstream = allow;
        self
    }

    async fn load_record_and_tokens(
        &self,
    ) -> Result<(UpstreamRecord, OAuthTokenBundle), SignerError> {
        let record = self
            .store
            .get_by_name(&self.upstream_name)
            .await
            .map_err(storage_error_to_signer)?
            .ok_or_else(|| SignerError::MissingCredentials {
                reason: "oauth upstream not found".to_owned(),
            })?;

        ensure_oauth_upstream_usable(&record, self.allow_disabled_upstream)?;
        let tokens = decrypt_upstream_tokens(&self.aead, &record)?;
        if cc_lb_oauth_protocol::refresh_requires_reconnect(record.last_apply_error.as_deref()) {
            if tokens.never_refresh {
                // A rejected long-lived credential cannot recover without an
                // operator reconnect; refuse it before dispatch so the request
                // fails over without another upstream round-trip.
                return Err(SignerError::ExpiredToken {
                    reason: "long-lived oauth access token rejected; reauthorization required"
                        .to_owned(),
                });
            }
            return Err(SignerError::MissingCredentials {
                reason: "oauth upstream requires reauthorization".to_owned(),
            });
        }
        Ok((record, tokens))
    }
}

impl fmt::Debug for AnthropicOAuthSignerFactory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AnthropicOAuthSignerFactory")
            .field("store", &"UpstreamStore")
            .field("aead", &"AeadService")
            .field("clock", &"Clock")
            .field("upstream_name", &self.upstream_name)
            .field(
                "refresh_handle",
                &self.refresh_handle.as_ref().map(|_| "LazyRefreshHandle"),
            )
            .field("refresh_locks", &"RefreshLocks")
            .field("refresh_upstream_id", &self.refresh_upstream_id)
            .finish()
    }
}

impl LazyRefreshConfigurable for AnthropicOAuthSignerFactory {
    fn with_lazy_refresh(
        &self,
        refresh_handle: Arc<dyn LazyRefreshHandle>,
        upstream_id: Uuid,
        refresh_locks: RefreshLocks,
    ) -> Self {
        let mut factory = self.clone();
        factory.refresh_handle = Some(refresh_handle);
        factory.refresh_locks = refresh_locks;
        factory.refresh_upstream_id = Some(upstream_id);
        factory
    }

    fn with_forced_generations(&self, forced_generations: ForcedRefreshGenerations) -> Self {
        let mut factory = self.clone();
        factory.forced_generations = forced_generations;
        factory
    }
}

impl ApiKeyAwareSignerFactory for AnthropicOAuthSignerFactory {
    fn with_router_choice(&self, router_chosen_upstream_name: String) -> Arc<dyn SignerFactory> {
        let mut factory = self.clone();
        if factory.upstream_name != router_chosen_upstream_name {
            factory.cached_state = None;
        }
        factory.upstream_name = router_chosen_upstream_name;
        Arc::new(factory)
    }
}

#[async_trait]
impl SignerFactory for AnthropicOAuthSignerFactory {
    async fn build(&self, _upstream: &Upstream) -> Result<Arc<dyn Signer>, SignerError> {
        if let Some(cached) = &self.cached_state {
            let guard = cached
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !guard.deleted
                && (guard.enabled || self.allow_disabled_upstream)
                && !guard.requires_reconnect
                && persisted_token_is_usable(guard.expires_at_unix_secs, self.clock.as_ref())
            {
                let upstream_id = self.refresh_upstream_id.unwrap_or(guard.upstream_id);
                return Ok(Arc::new(PersistedAnthropicOAuthSigner {
                    access_token: guard.access_token.clone(),
                    expires_at_unix_secs: guard.expires_at_unix_secs,
                    refresh_due_at_unix_secs: guard.refresh_due_at_unix_secs,
                    never_refresh: guard.never_refresh,
                    store: self.store.clone(),
                    aead: self.aead.clone(),
                    clock: self.clock.clone(),
                    upstream_id,
                    refresh_handle: self.refresh_handle.clone(),
                    refresh_locks: self.refresh_locks.clone(),
                    forced_generations: self.forced_generations.clone(),
                    allow_disabled_upstream: self.allow_disabled_upstream,
                    forced_refresh_generation: None,
                    cached_state: Some(Arc::clone(cached)),
                }));
            }
        }
        let (record, tokens) = self.load_record_and_tokens().await?;
        if let Some(cached) = &self.cached_state {
            let mut guard = cached
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if record.oauth_token_generation >= guard.oauth_token_generation {
                guard.access_token =
                    SecretString::new(tokens.access_token.clone().into_boxed_str());
                guard.expires_at_unix_secs = tokens.expires_at_unix_secs;
                guard.refresh_due_at_unix_secs = tokens.refresh_due_at_unix_secs();
                guard.never_refresh = tokens.never_refresh;
                guard.oauth_token_generation = record.oauth_token_generation;
                guard.spec_revision = record.revision;
                guard.enabled = record.enabled;
                guard.deleted = record.deleted_at_unix_secs.is_some();
                guard.requires_reconnect = false;
            }
        }
        Ok(Arc::new(PersistedAnthropicOAuthSigner {
            refresh_due_at_unix_secs: tokens.refresh_due_at_unix_secs(),
            access_token: SecretString::new(tokens.access_token.into_boxed_str()),
            expires_at_unix_secs: tokens.expires_at_unix_secs,
            never_refresh: tokens.never_refresh,
            store: self.store.clone(),
            aead: self.aead.clone(),
            clock: self.clock.clone(),
            upstream_id: self.refresh_upstream_id.unwrap_or(record.id),
            refresh_handle: self.refresh_handle.clone(),
            refresh_locks: self.refresh_locks.clone(),
            forced_generations: self.forced_generations.clone(),
            allow_disabled_upstream: self.allow_disabled_upstream,
            forced_refresh_generation: None,
            cached_state: self.cached_state.clone(),
        }))
    }
}

#[derive(Clone)]
struct PersistedAnthropicOAuthSigner {
    access_token: SecretString,
    expires_at_unix_secs: u64,
    refresh_due_at_unix_secs: u64,
    never_refresh: bool,
    store: Arc<dyn UpstreamStore>,
    aead: Arc<AeadService>,
    clock: ClockHandle,
    upstream_id: Uuid,
    refresh_handle: Option<Arc<dyn LazyRefreshHandle>>,
    refresh_locks: RefreshLocks,
    forced_generations: ForcedRefreshGenerations,
    allow_disabled_upstream: bool,
    forced_refresh_generation: Option<u64>,
    cached_state: Option<SharedAnthropicOAuthState>,
}

impl fmt::Debug for PersistedAnthropicOAuthSigner {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PersistedAnthropicOAuthSigner")
            .field("access_token", &"[REDACTED]")
            .field("expires_at_unix_secs", &self.expires_at_unix_secs)
            .field("never_refresh", &self.never_refresh)
            .field("store", &"UpstreamStore")
            .field("aead", &"AeadService")
            .field("clock", &"Clock")
            .field("upstream_id", &self.upstream_id)
            .field(
                "refresh_handle",
                &self.refresh_handle.as_ref().map(|_| "LazyRefreshHandle"),
            )
            .field("refresh_locks", &"RefreshLocks")
            .finish()
    }
}

impl PersistedAnthropicOAuthSigner {
    async fn on_unauthorized_refresh(
        &self,
    ) -> Result<(OAuthTokenBundle, Option<u64>), SignerError> {
        let upstream_key = self.upstream_id.to_string();
        let requested_at = std::time::Instant::now();
        let lock = single_flight::lock_for(&self.refresh_locks, "upstream", &upstream_key);
        let mut slot = lock.lock().await;

        let (record, current) = self.load_current_tokens().await?;
        let oauth_token_generation = record.oauth_token_generation;
        if self.storage_has_newer_usable_token(&current) {
            self.sync_cached_state(&record, &current);
            let forced = self
                .forced_generations
                .get(&self.upstream_id)
                .and_then(|gen_entry| {
                    (*gen_entry == oauth_token_generation).then_some(oauth_token_generation)
                });
            return Ok((current, forced));
        }

        if current.never_refresh {
            // A long-lived credential was rejected by Anthropic. Rotating it here
            // would destroy the 365-day grant and yield an 8-hour token at best,
            // so record the reconnect-required state routing honors and surface
            // a terminal error that asks the operator to reauthorize.
            self.persist_reconnect_required(oauth_token_generation)
                .await;
            return Err(SignerError::ExpiredToken {
                reason: "long-lived oauth access token rejected; reauthorization required"
                    .to_owned(),
            });
        }

        let refresh_handle =
            self.refresh_handle
                .as_ref()
                .ok_or_else(|| SignerError::SigningFailed {
                    reason: "oauth refresh handle unavailable".to_owned(),
                })?;
        slot.refresh(requested_at, refresh_handle.refresh_one(self.upstream_id))
            .await
            .map_err(|source| SignerError::SigningFailed {
                reason: source.to_string(),
            })?;

        let (record, refreshed) = self.load_current_tokens().await?;
        if persisted_token_is_usable(refreshed.expires_at_unix_secs, self.clock.as_ref()) {
            let refreshed_generation = record.oauth_token_generation;
            self.sync_cached_state(&record, &refreshed);
            self.forced_generations
                .insert(self.upstream_id, refreshed_generation);
            Ok((refreshed, Some(refreshed_generation)))
        } else {
            Err(SignerError::ExpiredToken {
                reason: "oauth access token expired".to_owned(),
            })
        }
    }

    /// Cache the stored token if another task or replica replaced the cached one.
    async fn adopt_newer_stored_token(&self) -> Result<(), SignerError> {
        let Some(cached) = &self.cached_state else {
            return Ok(());
        };
        let cached_generation = cached
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .oauth_token_generation;
        let stored_generation = self
            .store
            .read_oauth_token_generation(self.upstream_id)
            .await
            .map_err(storage_error_to_signer)?;
        if stored_generation.is_some_and(|stored| stored > cached_generation) {
            let (record, tokens) = self.load_stored_tokens().await?;
            self.sync_cached_state(&record, &tokens);
        }
        Ok(())
    }

    /// Cache `tokens` and the reconnect mark of the `record` that holds them,
    /// unless the cache already has this generation or a newer one.
    fn sync_cached_state(&self, record: &UpstreamRecord, tokens: &OAuthTokenBundle) {
        if let Some(cached) = &self.cached_state {
            let mut guard = cached
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if record.oauth_token_generation > guard.oauth_token_generation {
                guard.access_token =
                    SecretString::new(tokens.access_token.clone().into_boxed_str());
                guard.expires_at_unix_secs = tokens.expires_at_unix_secs;
                guard.refresh_due_at_unix_secs = tokens.refresh_due_at_unix_secs();
                guard.never_refresh = tokens.never_refresh;
                guard.oauth_token_generation = record.oauth_token_generation;
                guard.requires_reconnect = cc_lb_oauth_protocol::refresh_requires_reconnect(
                    record.last_apply_error.as_deref(),
                );
            }
        }
    }

    /// Load the stored credential with the record it belongs to.
    async fn load_stored_tokens(&self) -> Result<(UpstreamRecord, OAuthTokenBundle), SignerError> {
        let record = self
            .store
            .get_by_id(self.upstream_id)
            .await
            .map_err(storage_error_to_signer)?
            .ok_or_else(|| SignerError::MissingCredentials {
                reason: "oauth upstream not found".to_owned(),
            })?;
        ensure_oauth_upstream_usable(&record, self.allow_disabled_upstream)?;
        let tokens = decrypt_upstream_tokens(&self.aead, &record)?;
        Ok((record, tokens))
    }

    /// Like [`Self::load_stored_tokens`], but refuses a refreshable credential
    /// that needs a reconnect.
    async fn load_current_tokens(&self) -> Result<(UpstreamRecord, OAuthTokenBundle), SignerError> {
        let (record, tokens) = self.load_stored_tokens().await?;
        if !tokens.never_refresh
            && cc_lb_oauth_protocol::refresh_requires_reconnect(record.last_apply_error.as_deref())
        {
            return Err(SignerError::MissingCredentials {
                reason: "oauth upstream requires reauthorization".to_owned(),
            });
        }
        Ok((record, tokens))
    }

    /// Record the same reconnect-required reason the usage poll writes for a
    /// rejected credential. The generation guard keeps a reconnect that
    /// replaced the credential meanwhile from being marked.
    async fn persist_reconnect_required(&self, oauth_token_generation: u64) {
        let status = UpstreamStatusUpdate {
            last_apply_error: Some(Some(REJECTED_STATUS_401_REASON.to_owned())),
            expected_oauth_token_generation: Some(oauth_token_generation),
            ..UpstreamStatusUpdate::default()
        };
        match self.store.set_status(self.upstream_id, status).await {
            Ok(()) | Err(StorageError::Conflict { .. }) => {}
            Err(error) => tracing::warn!(
                upstream_id = %self.upstream_id,
                %error,
                "failed to record reconnect-required state for rejected oauth credential",
            ),
        }
        if let Some(cached) = &self.cached_state {
            let mut guard = cached
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.oauth_token_generation == oauth_token_generation {
                guard.requires_reconnect = true;
            }
        }
    }

    fn storage_has_newer_usable_token(&self, current: &OAuthTokenBundle) -> bool {
        persisted_token_is_usable(current.expires_at_unix_secs, self.clock.as_ref())
            && current.access_token != self.access_token.expose_secret()
    }

    fn with_tokens(
        &self,
        tokens: OAuthTokenBundle,
        forced_refresh_generation: Option<u64>,
    ) -> Self {
        Self {
            refresh_due_at_unix_secs: tokens.refresh_due_at_unix_secs(),
            access_token: SecretString::new(tokens.access_token.into_boxed_str()),
            expires_at_unix_secs: tokens.expires_at_unix_secs,
            never_refresh: tokens.never_refresh,
            store: self.store.clone(),
            aead: self.aead.clone(),
            clock: self.clock.clone(),
            upstream_id: self.upstream_id,
            refresh_handle: self.refresh_handle.clone(),
            refresh_locks: self.refresh_locks.clone(),
            forced_generations: self.forced_generations.clone(),
            allow_disabled_upstream: self.allow_disabled_upstream,
            forced_refresh_generation,
            cached_state: self.cached_state.clone(),
        }
    }

    fn maybe_trigger_soft_refresh(&self, now_unix_secs: u64) {
        // Long-lived credentials must never schedule a background refresh:
        // rotating one makes Anthropic revoke the 365-day grant.
        if self.never_refresh {
            return;
        }
        if now_unix_secs < self.refresh_due_at_unix_secs {
            return;
        }
        let Some(handle) = self.refresh_handle.clone() else {
            return;
        };
        let lock = single_flight::lock_for(
            &self.refresh_locks,
            "soft_refresh",
            &self.upstream_id.to_string(),
        );
        let Ok(guard) = lock.try_lock_owned() else {
            return;
        };
        let signer = self.clone();
        tokio::spawn(async move {
            let _guard = guard;
            let upstream_id = signer.upstream_id;
            if let Err(error) = signer.adopt_newer_stored_token().await {
                tracing::debug!(
                    upstream_id = %upstream_id,
                    error = %error,
                    "could not check for a newer stored oauth token",
                );
            }
            if let Err(error) = handle.enqueue_only(upstream_id).await {
                tracing::warn!(
                    upstream_id = %upstream_id,
                    error = %error,
                    "oauth soft-window background refresh enqueue failed",
                );
            }
        });
    }
}

#[async_trait]
impl Signer for PersistedAnthropicOAuthSigner {
    async fn sign(
        &self,
        mut shaped: ShapedRequest,
        capability: &mut SigningCapability,
    ) -> Result<SignedRequest, SignerError> {
        let now = unix_secs(self.clock.now());
        if self.expires_at_unix_secs <= now.saturating_add(ACCESS_TOKEN_EXPIRY_SKEW_SECS) {
            return Err(SignerError::ExpiredToken {
                reason: "oauth access token expired".to_owned(),
            });
        }
        self.maybe_trigger_soft_refresh(now);
        let header_value = bearer_header_value(self.access_token.expose_secret())?;
        let headers = shaped.headers_mut();
        strip_provider_credential_headers(headers);
        // Cloudflare edge rejects Anthropic requests carrying an inbound `request-id` header.
        headers.remove("request-id");
        // A workspace only scopes API keys; an OAuth request never carries one.
        headers.remove(cc_lb_domain::ANTHROPIC_WORKSPACE_ID_HEADER);
        headers.insert(AUTHORIZATION, header_value);
        merge_anthropic_beta(headers)?;
        Ok(SignedRequest::from_shaped(shaped, capability))
    }

    async fn on_unauthorized(&self, _err: &UpstreamError) -> RetryDecision {
        match self.on_unauthorized_refresh().await {
            Ok((tokens, forced_refresh_generation)) => RetryDecision::Refresh {
                new_signer: Arc::new(self.with_tokens(tokens, forced_refresh_generation)),
            },
            Err(_) => RetryDecision::Fail,
        }
    }

    async fn on_retry_unauthorized(&self, _err: &UpstreamError) {
        if let Some(generation) = self.forced_refresh_generation {
            self.persist_reconnect_required(generation).await;
        }
    }
}

fn ensure_oauth_upstream_usable(
    record: &UpstreamRecord,
    allow_disabled: bool,
) -> Result<(), SignerError> {
    if record.kind != cc_lb_storage_api::upstream::UpstreamKind::AnthropicOauth
        || record.deleted_at_unix_secs.is_some()
    {
        return Err(SignerError::MissingCredentials {
            reason: "oauth upstream not found".to_owned(),
        });
    }
    if !record.enabled && !allow_disabled {
        return Err(SignerError::MissingCredentials {
            reason: "oauth upstream disabled".to_owned(),
        });
    }
    Ok(())
}

fn decrypt_upstream_tokens(
    aead: &AeadService,
    record: &UpstreamRecord,
) -> Result<OAuthTokenBundle, SignerError> {
    let encrypted =
        record
            .oauth_credentials
            .as_ref()
            .ok_or_else(|| SignerError::MissingCredentials {
                reason: "oauth credentials not found".to_owned(),
            })?;
    encrypted
        .decrypt(aead, record.id.as_bytes())
        .map_err(|source| SignerError::SigningFailed {
            reason: source.to_string(),
        })
}

fn persisted_token_is_usable(expires_at_unix_secs: u64, clock: &dyn Clock) -> bool {
    expires_at_unix_secs > unix_secs(clock.now()).saturating_add(ACCESS_TOKEN_EXPIRY_SKEW_SECS)
}

fn storage_error_to_signer(source: StorageError) -> SignerError {
    if source.is_retryable() {
        SignerError::StorageUnavailable {
            reason: "storage unavailable".to_owned(),
        }
    } else {
        SignerError::SigningFailed {
            reason: source.to_string(),
        }
    }
}

fn merge_anthropic_beta(headers: &mut HeaderMap) -> Result<(), SignerError> {
    let header_value = {
        let mut header_count = 0usize;
        let mut flags: Vec<&str> = Vec::new();
        for value in headers.get_all("anthropic-beta") {
            header_count += 1;
            let value = value
                .to_str()
                .map_err(|source| SignerError::SigningFailed {
                    reason: source.to_string(),
                })?;
            for flag in value
                .split(',')
                .map(str::trim)
                .filter(|flag| !flag.is_empty())
            {
                if !flags.contains(&flag) {
                    flags.push(flag);
                }
            }
        }

        let has_oauth = flags.contains(&ANTHROPIC_OAUTH_BETA);
        if has_oauth && header_count == 1 {
            return Ok(());
        }

        if flags.is_empty() {
            HeaderValue::from_static(ANTHROPIC_OAUTH_BETA)
        } else {
            if !has_oauth {
                let insert_at = usize::from(flags[0] == ANTHROPIC_CLAUDE_CODE_BETA);
                flags.insert(insert_at, ANTHROPIC_OAUTH_BETA);
            }
            let value = flags.join(",");
            HeaderValue::from_str(&value).map_err(|source| SignerError::SigningFailed {
                reason: source.to_string(),
            })?
        }
    };

    headers.remove("anthropic-beta");
    headers.insert("anthropic-beta", header_value);
    Ok(())
}

fn bearer_header_value(token: &str) -> Result<HeaderValue, SignerError> {
    let mut value = Vec::with_capacity("Bearer ".len() + token.len());
    value.extend_from_slice(b"Bearer ");
    value.extend_from_slice(token.as_bytes());
    HeaderValue::from_bytes(&value).map_err(|source| SignerError::SigningFailed {
        reason: source.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};

    use async_trait::async_trait;
    use bytes::Bytes;
    use cc_lb_aead::{AeadService, EncryptedOAuthTokens, OAuthTokenBundle};
    use cc_lb_clock::TestClock;
    use cc_lb_storage_api::upstream::{UpstreamKind, UpstreamStatusUpdate};
    use cc_lb_storage_api::{
        StorageError, StorageResult, UpstreamCreate, UpstreamRecord, UpstreamRecordId,
        UpstreamStore, UpstreamUpdate, validate_identifier,
    };
    use cc_lb_upstream::{
        DialectError, DialectShapeContext, ShapedRequestBuilder, UpstreamDialect, shape_request,
        sign_request,
    };
    use http::header::{AUTHORIZATION, USER_AGENT};
    use http::{HeaderMap, HeaderValue, Method, StatusCode};
    use tokio::sync::Mutex;
    use url::Url;

    use super::*;

    struct MemoryUpstreamStore {
        clock: ClockHandle,
        records: Mutex<Vec<UpstreamRecord>>,
    }

    impl Default for MemoryUpstreamStore {
        fn default() -> Self {
            Self {
                clock: Arc::new(TestClock::new_at_secs(1_700_000_000)),
                records: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl UpstreamStore for MemoryUpstreamStore {
        async fn create(&self, create: UpstreamCreate) -> StorageResult<UpstreamRecord> {
            validate_identifier("upstream.name", &create.name)?;
            let mut records = self.records.lock().await;
            if records.iter().any(|record| record.id == create.id) {
                return Err(conflict("upstream id already exists"));
            }
            if records.iter().any(|record| record.name == create.name) {
                return Err(conflict("upstream name already exists"));
            }
            let now = now_secs(self.clock.as_ref());
            let (oauth_credentials, oauth_never_refresh, oauth_token_generation) =
                match create.oauth_tokens {
                    Some(oauth) => (Some(oauth.tokens), oauth.never_refresh, 1),
                    None => (None, false, 0),
                };
            let record = UpstreamRecord {
                owner_epoch: 0,
                billing_identity_revision: 0,
                wif_auth_revision: 0,
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: create.id,
                name: create.name,
                kind: create.kind,
                base_url: create.base_url,
                enabled: true,
                oauth_credentials,
                oauth_never_refresh,
                api_key_ciphertext: create.api_key_ciphertext,
                last_apply_error: None,
                last_apply_at_unix_secs: None,
                deleted_at_unix_secs: None,
                revision: 1,
                oauth_token_generation,
                created_at_unix_secs: now,
                updated_at_unix_secs: now,
                warmup_enabled: create.warmup_enabled,
                warmup_dialect_plugin: None,
                last_warmup_at_unix_secs: None,
                workspace_id: create.workspace_id,
                credential_mode: Default::default(),
                wif_config: None,
                wif_config_hash: None,
            };
            records.push(record.clone());
            Ok(record)
        }

        async fn get_by_name(&self, name: &str) -> StorageResult<Option<UpstreamRecord>> {
            Ok(self
                .records
                .lock()
                .await
                .iter()
                .find(|record| record.name == name && record.deleted_at_unix_secs.is_none())
                .cloned())
        }

        async fn get_by_id(&self, id: UpstreamRecordId) -> StorageResult<Option<UpstreamRecord>> {
            Ok(self
                .records
                .lock()
                .await
                .iter()
                .find(|record| record.id == id)
                .cloned())
        }

        async fn list(
            &self,
            after: Option<UpstreamRecordId>,
            limit: usize,
        ) -> StorageResult<Vec<UpstreamRecord>> {
            let mut records = self.records.lock().await.clone();
            records.sort_by_key(|record| record.id);
            let start = after
                .and_then(|id| {
                    records
                        .iter()
                        .position(|record| record.id == id)
                        .map(|index| index + 1)
                })
                .unwrap_or(0);
            Ok(records.into_iter().skip(start).take(limit).collect())
        }

        async fn update(
            &self,
            id: UpstreamRecordId,
            expected_revision: u64,
            update: UpstreamUpdate,
        ) -> StorageResult<UpstreamRecord> {
            self.mutate(id, Some(expected_revision), |record| {
                if let Some(name) = update.name {
                    record.name = name;
                }
                if let Some(base_url) = update.base_url {
                    record.base_url = base_url;
                }
                if let Some(enabled) = update.enabled {
                    record.enabled = enabled;
                }
                if let Some(api_key_ciphertext) = update.api_key_ciphertext {
                    record.api_key_ciphertext = Some(api_key_ciphertext);
                }
                Ok(())
            })
            .await
        }

        async fn set_status(
            &self,
            id: UpstreamRecordId,
            status: UpstreamStatusUpdate,
        ) -> StorageResult<()> {
            self.mutate(id, None, |record| {
                if status
                    .expected_oauth_token_generation
                    .is_some_and(|expected| record.oauth_token_generation != expected)
                {
                    return Err(conflict("stale oauth token generation"));
                }
                if let Some(value) = status.last_apply_error {
                    record.last_apply_error = value;
                }
                if let Some(value) = status.last_apply_at_unix_secs {
                    record.last_apply_at_unix_secs = value;
                }
                if let Some(value) = status.last_warmup_at_unix_secs {
                    record.last_warmup_at_unix_secs = value;
                }
                Ok(())
            })
            .await?;
            Ok(())
        }

        async fn store_oauth_tokens(
            &self,
            id: UpstreamRecordId,
            expected_revision: u64,
            tokens: EncryptedOAuthTokens,
            never_refresh: bool,
        ) -> StorageResult<UpstreamRecord> {
            let updated = self
                .mutate(id, Some(expected_revision), |record| {
                    record.oauth_credentials = Some(tokens);
                    record.oauth_never_refresh = never_refresh;
                    record.oauth_token_generation += 1;
                    record.last_apply_error = None;
                    Ok(())
                })
                .await?;
            Ok(updated)
        }

        async fn complete_refresh(
            &self,
            id: UpstreamRecordId,
            _holder: UpstreamRecordId,
            tokens: EncryptedOAuthTokens,
        ) -> StorageResult<UpstreamRecord> {
            self.mutate(id, None, |record| {
                record.oauth_credentials = Some(tokens);
                record.oauth_token_generation += 1;
                record.last_apply_error = None;
                Ok(())
            })
            .await
        }

        async fn set_last_apply_error(
            &self,
            _id: UpstreamRecordId,
            _error: Option<String>,
        ) -> StorageResult<()> {
            Ok(())
        }

        async fn soft_delete(
            &self,
            id: UpstreamRecordId,
            expected_revision: u64,
        ) -> StorageResult<()> {
            self.mutate(id, Some(expected_revision), |record| {
                record.deleted_at_unix_secs = Some(now_secs(self.clock.as_ref()));
                Ok(())
            })
            .await?;
            Ok(())
        }

        async fn hard_delete(&self, id: UpstreamRecordId) -> StorageResult<()> {
            self.records.lock().await.retain(|record| record.id != id);
            Ok(())
        }

        async fn clear_warmup_dialect_plugin(
            &self,
            _id: Uuid,
            _expected_revision: u64,
        ) -> StorageResult<Option<UpstreamRecord>> {
            Ok(None)
        }
    }

    impl MemoryUpstreamStore {
        async fn mutate<F>(
            &self,
            id: UpstreamRecordId,
            expected_revision: Option<u64>,
            mutate: F,
        ) -> StorageResult<UpstreamRecord>
        where
            F: FnOnce(&mut UpstreamRecord) -> StorageResult<()>,
        {
            let mut records = self.records.lock().await;
            let record = records
                .iter_mut()
                .find(|record| record.id == id)
                .ok_or_else(|| conflict("upstream not found"))?;
            if expected_revision.is_some_and(|expected| record.revision != expected) {
                return Err(conflict("stale upstream revision"));
            }
            mutate(record)?;
            record.revision += 1;
            record.updated_at_unix_secs = now_secs(self.clock.as_ref());
            Ok(record.clone())
        }
    }

    #[tokio::test]
    async fn build_missing_returns_missing_credentials() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let factory =
            AnthropicOAuthSignerFactory::for_upstream_name(store, aead(), "missing", clock);

        let error = build_error(&factory).await;

        assert!(matches!(error, SignerError::MissingCredentials { .. }));
    }

    #[tokio::test]
    async fn build_disabled_returns_missing_credentials() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let record = store.get_by_name("primary").await.unwrap().unwrap();
        store
            .update(
                record.id,
                record.revision,
                UpstreamUpdate {
                    enabled: Some(false),
                    ..UpstreamUpdate::default()
                },
            )
            .await
            .unwrap();
        let factory =
            AnthropicOAuthSignerFactory::for_upstream_name(store, service, "primary", clock);

        let error = build_error(&factory).await;

        assert!(matches!(error, SignerError::MissingCredentials { .. }));
    }

    #[tokio::test]
    async fn build_disabled_with_allow_disabled_upstream_succeeds() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let record = store.get_by_name("primary").await.unwrap().unwrap();
        store
            .update(
                record.id,
                record.revision,
                UpstreamUpdate {
                    enabled: Some(false),
                    ..UpstreamUpdate::default()
                },
            )
            .await
            .unwrap();
        let factory =
            AnthropicOAuthSignerFactory::for_upstream_name(store, service, "primary", clock)
                .allow_disabled_upstream(true);

        let signer = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .expect("disabled upstream should sign when allow_disabled_upstream is true");

        let signed = sign_request(signer.as_ref(), shaped_request())
            .await
            .unwrap();
        assert_eq!(
            signed
                .headers()
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer access-token")
        );
    }

    #[tokio::test]
    async fn build_deleted_with_allow_disabled_upstream_still_rejects() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let record = store.get_by_name("primary").await.unwrap().unwrap();
        store.soft_delete(record.id, record.revision).await.unwrap();
        let factory =
            AnthropicOAuthSignerFactory::for_upstream_name(store, service, "primary", clock)
                .allow_disabled_upstream(true);

        let error = build_error(&factory).await;

        assert!(matches!(error, SignerError::MissingCredentials { .. }));
    }

    #[tokio::test]
    async fn build_expired_token_returns_expired_token_error() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref())),
                false,
            )
            .await
            .unwrap();
        let factory =
            AnthropicOAuthSignerFactory::for_upstream_name(store, service, "primary", clock);
        let signer = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap();

        let error = sign_request(signer.as_ref(), shaped_request())
            .await
            .unwrap_err();

        assert!(matches!(error, SignerError::ExpiredToken { .. }));
    }

    #[tokio::test]
    async fn decryption_failure_with_wrong_aad_returns_aead_error() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        let wrong_record = create_upstream(&store, "wrong-aad").await;
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, wrong_record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let factory =
            AnthropicOAuthSignerFactory::for_upstream_name(store, service, "primary", clock);

        let error = build_error(&factory).await;

        assert!(
            matches!(error, SignerError::SigningFailed { reason } if reason.contains("decryption failed"))
        );
    }

    #[tokio::test]
    async fn signer_sets_bearer_header_with_access_token() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let factory =
            AnthropicOAuthSignerFactory::for_upstream_name(store, service, "primary", clock);
        let signer = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap();

        let signed = sign_request(signer.as_ref(), shaped_request())
            .await
            .unwrap();

        assert_eq!(
            signed
                .headers()
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer access-token")
        );
    }

    /// OAU-04 / OAU-05: an OAuth request drops an inherited `x-api-key` and
    /// every client `anthropic-workspace-id`, and carries only the bearer.
    #[tokio::test]
    async fn oau_04_signer_strips_api_key_and_workspace_headers() {
        let signer = persisted_signer().await;
        let mut shaped = shaped_request();
        let headers = shaped.headers_mut();
        headers.insert("x-api-key", HeaderValue::from_static("sk-ant-inherited"));
        headers.insert(
            "x-openai-actor-authorization",
            HeaderValue::from_static("1"),
        );
        headers.append(
            cc_lb_domain::ANTHROPIC_WORKSPACE_ID_HEADER,
            HeaderValue::from_static("wrkspc_client"),
        );
        headers.append(
            cc_lb_domain::ANTHROPIC_WORKSPACE_ID_HEADER,
            HeaderValue::from_static("wrkspc_client2"),
        );

        let signed = sign_request(signer.as_ref(), shaped).await.unwrap();

        assert!(!signed.headers().contains_key("x-api-key"));
        assert!(
            !signed
                .headers()
                .contains_key("x-openai-actor-authorization")
        );
        assert!(
            !signed
                .headers()
                .contains_key(cc_lb_domain::ANTHROPIC_WORKSPACE_ID_HEADER)
        );
        assert_eq!(
            signed
                .headers()
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer access-token")
        );
    }

    #[tokio::test]
    async fn merge_anthropic_beta_preserves_client_flags_persisted_signer() {
        let signer = persisted_signer().await;

        let signed = sign_request(
            signer.as_ref(),
            shaped_request_with_beta(Some(CLIENT_BETA_FLAGS_WITHOUT_OAUTH)),
        )
        .await
        .unwrap();

        assert_eq!(anthropic_beta(&signed), MERGED_CLIENT_BETA_FLAGS);
    }

    #[tokio::test]
    async fn merge_anthropic_beta_adds_oauth_when_absent_persisted_signer() {
        let signer = persisted_signer().await;

        let signed = sign_request(signer.as_ref(), shaped_request_with_beta(None))
            .await
            .unwrap();

        assert_eq!(anthropic_beta(&signed), ANTHROPIC_OAUTH_BETA);
    }

    #[tokio::test]
    async fn merge_anthropic_beta_prepends_oauth_when_claude_code_is_not_first() {
        let signer = persisted_signer().await;

        let signed = sign_request(
            signer.as_ref(),
            shaped_request_with_beta(Some(HAIKU_CLIENT_BETA_FLAGS_WITHOUT_OAUTH)),
        )
        .await
        .unwrap();

        assert_eq!(anthropic_beta(&signed), MERGED_HAIKU_CLIENT_BETA_FLAGS);
    }

    #[tokio::test]
    async fn merge_anthropic_beta_no_duplicate_when_oauth_already_present_persisted_signer() {
        let signer = persisted_signer().await;

        let signed = sign_request(
            signer.as_ref(),
            shaped_request_with_beta(Some("claude-code-20250219, oauth-2025-04-20")),
        )
        .await
        .unwrap();

        assert_eq!(
            anthropic_beta(&signed),
            "claude-code-20250219, oauth-2025-04-20"
        );
    }

    #[tokio::test]
    async fn merge_anthropic_beta_preserves_exact_native_header_when_oauth_present() {
        let signer = persisted_signer().await;
        let native = "claude-code-20250219,oauth-2025-04-20,interleaved-thinking-2025-05-14";

        let signed = sign_request(signer.as_ref(), shaped_request_with_beta(Some(native)))
            .await
            .unwrap();

        assert_eq!(anthropic_beta(&signed), native);
    }

    #[tokio::test]
    async fn merge_anthropic_beta_consolidates_repeated_headers_when_oauth_on_second_line() {
        let signer = persisted_signer().await;
        let mut shaped = shaped_request();
        shaped
            .headers_mut()
            .append("anthropic-beta", "claude-code-20250219".parse().unwrap());
        shaped
            .headers_mut()
            .append("anthropic-beta", "oauth-2025-04-20".parse().unwrap());

        let signed = sign_request(signer.as_ref(), shaped).await.unwrap();

        let values: Vec<&str> = signed
            .headers()
            .get_all("anthropic-beta")
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(values, vec!["claude-code-20250219,oauth-2025-04-20"]);
    }

    const CLIENT_BETA_FLAGS_WITHOUT_OAUTH: &str = "claude-code-20250219,interleaved-thinking-2025-05-14,context-management-2025-06-27,prompt-caching-scope-2026-01-05,effort-2025-11-24,structured-outputs-2025-12-15";
    const MERGED_CLIENT_BETA_FLAGS: &str = "claude-code-20250219,oauth-2025-04-20,interleaved-thinking-2025-05-14,context-management-2025-06-27,prompt-caching-scope-2026-01-05,effort-2025-11-24,structured-outputs-2025-12-15";
    const HAIKU_CLIENT_BETA_FLAGS_WITHOUT_OAUTH: &str = "interleaved-thinking-2025-05-14,context-management-2025-06-27,claude-code-20250219,thinking-token-count-2026-05-13,advanced-tool-use-2025-11-20";
    const MERGED_HAIKU_CLIENT_BETA_FLAGS: &str = "oauth-2025-04-20,interleaved-thinking-2025-05-14,context-management-2025-06-27,claude-code-20250219,thinking-token-count-2026-05-13,advanced-tool-use-2025-11-20";

    async fn persisted_signer() -> Arc<dyn Signer> {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let factory =
            AnthropicOAuthSignerFactory::for_upstream_name(store, service, "primary", clock);
        factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap()
    }

    fn shaped_request_with_beta(value: Option<&str>) -> ShapedRequest {
        let mut shaped = shaped_request();
        if let Some(value) = value {
            shaped
                .headers_mut()
                .insert("anthropic-beta", value.parse().unwrap());
        }
        shaped
    }

    fn anthropic_beta(signed: &SignedRequest) -> &str {
        signed
            .headers()
            .get("anthropic-beta")
            .and_then(|value| value.to_str().ok())
            .unwrap()
    }

    #[tokio::test]
    async fn persisted_signer_refreshes_on_unauthorized() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let refresh_handle = Arc::new(RefreshingLazyHandle {
            store: store.clone(),
            aead: service.clone(),
            clock: clock.clone(),
            calls: AtomicU32::new(0),
        });
        let base = AnthropicOAuthSignerFactory::for_upstream_name(store, service, "primary", clock);
        let factory = AnthropicOAuthSignerFactoryWithLazyRefresh::new(
            base,
            refresh_handle.clone(),
            record.id,
        );
        let signer = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap();

        let new_signer = match signer.on_unauthorized(&unauthorized_error()).await {
            RetryDecision::Refresh { new_signer } => new_signer,
            RetryDecision::Fail => panic!("persisted signer did not refresh on unauthorized"),
        };
        let signed = sign_request(new_signer.as_ref(), shaped_request())
            .await
            .unwrap();

        assert_eq!(refresh_handle.call_count(), 1);
        assert_eq!(
            signed
                .headers()
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer refreshed-access-token")
        );
    }

    #[tokio::test]
    async fn soft_refresh_never_overwrites_the_same_or_a_newer_cached_token() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        let now = now_secs(clock.as_ref());
        let stored = store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens_with_access_token(&service, record.id, "stored", now + 28_800),
                false,
            )
            .await
            .unwrap();
        for (cached_generation, requires_reconnect, expected) in [
            (stored.oauth_token_generation - 1, false, ("stored", false)),
            (stored.oauth_token_generation, true, ("cached", true)),
            (stored.oauth_token_generation + 1, false, ("cached", false)),
        ] {
            let cached = cached_state(record.id, cached_generation, now + 200, requires_reconnect);
            let signer = cached_signer(&store, &service, &clock, &cached);
            signer.adopt_newer_stored_token().await.unwrap();
            // A slower path that read the same generation earlier.
            let (record, tokens) = signer.load_current_tokens().await.unwrap();
            signer.sync_cached_state(&record, &tokens);
            let guard = cached.read().unwrap();
            assert_eq!(
                (guard.access_token.expose_secret(), guard.requires_reconnect),
                expected,
                "cached generation {cached_generation}"
            );
        }
    }

    /// Another replica used the new login first, got a 401 and marked it.
    #[tokio::test]
    async fn adopting_a_rejected_login_keeps_its_reconnect_mark() {
        for never_refresh in [false, true] {
            let clock = test_clock();
            let store = Arc::new(MemoryUpstreamStore::default());
            let record = create_upstream(&store, "primary").await;
            let service = aead();
            let now = now_secs(clock.as_ref());
            let tokens = EncryptedOAuthTokens::encrypt(
                &service,
                &OAuthTokenBundle {
                    oauth_profile: Default::default(),
                    access_token: "rejected".to_owned(),
                    refresh_token: "refresh-token".to_owned(),
                    account_id: None,
                    project_id: None,
                    expires_at_unix_secs: now + 28_800,
                    issued_at_unix_secs: None,
                    refresh_token_expires_at_unix_secs: None,
                    scopes: vec!["messages".to_owned()],
                    never_refresh,
                    muse: None,
                },
                record.id.as_bytes(),
            )
            .unwrap();
            let stored = store
                .store_oauth_tokens(record.id, record.revision, tokens, never_refresh)
                .await
                .unwrap();
            store
                .set_status(
                    record.id,
                    UpstreamStatusUpdate {
                        last_apply_error: Some(Some(REJECTED_STATUS_401_REASON.to_owned())),
                        expected_oauth_token_generation: Some(stored.oauth_token_generation),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            let cached = cached_state(
                record.id,
                stored.oauth_token_generation - 1,
                now + 200,
                false,
            );

            cached_signer(&store, &service, &clock, &cached)
                .adopt_newer_stored_token()
                .await
                .unwrap();

            {
                let guard = cached.read().unwrap();
                assert_eq!(
                    (
                        guard.access_token.expose_secret(),
                        guard.oauth_token_generation,
                        guard.never_refresh,
                        guard.requires_reconnect,
                    ),
                    (
                        "rejected",
                        stored.oauth_token_generation,
                        never_refresh,
                        true
                    ),
                );
            }
            let factory = AnthropicOAuthSignerFactory::for_upstream_name(
                store.clone(),
                service,
                "primary",
                clock,
            )
            .with_cached_state(cached);
            // The next request is refused before it reaches the provider.
            build_error(&factory).await;
        }
    }

    fn cached_state(
        upstream_id: Uuid,
        oauth_token_generation: u64,
        expires_at_unix_secs: u64,
        requires_reconnect: bool,
    ) -> SharedAnthropicOAuthState {
        Arc::new(RwLock::new(AnthropicOAuthCachedState {
            upstream_id,
            access_token: SecretString::from("cached"),
            expires_at_unix_secs,
            refresh_due_at_unix_secs: expires_at_unix_secs - 300,
            never_refresh: false,
            oauth_token_generation,
            spec_revision: 1,
            enabled: true,
            deleted: false,
            requires_reconnect,
        }))
    }

    /// The signer a request gets from `cached`.
    fn cached_signer(
        store: &Arc<MemoryUpstreamStore>,
        aead: &Arc<AeadService>,
        clock: &ClockHandle,
        cached: &SharedAnthropicOAuthState,
    ) -> PersistedAnthropicOAuthSigner {
        let guard = cached.read().unwrap();
        PersistedAnthropicOAuthSigner {
            access_token: guard.access_token.clone(),
            expires_at_unix_secs: guard.expires_at_unix_secs,
            refresh_due_at_unix_secs: guard.refresh_due_at_unix_secs,
            never_refresh: guard.never_refresh,
            store: store.clone(),
            aead: aead.clone(),
            clock: clock.clone(),
            upstream_id: guard.upstream_id,
            refresh_handle: None,
            refresh_locks: new_refresh_locks(),
            forced_generations: new_forced_refresh_generations(),
            allow_disabled_upstream: false,
            forced_refresh_generation: None,
            cached_state: Some(cached.clone()),
        }
    }

    #[tokio::test]
    async fn waiters_share_one_failed_refresh() {
        /// Waits until `released` is closed, then fails.
        struct FailOnRelease {
            calls: AtomicU32,
            released: tokio::sync::Semaphore,
        }

        #[async_trait]
        impl LazyRefreshHandle for FailOnRelease {
            async fn refresh_one(&self, _: Uuid) -> Result<(), LazyRefreshError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let _ = self.released.acquire().await;
                Err(LazyRefreshError::Failed {
                    reason: "token endpoint is down".to_owned(),
                })
            }
        }

        #[derive(Clone, Copy, Debug)]
        enum RefreshDuring {
            /// A rejected long-lived token fails when the signer is built.
            Build,
            /// The token expires after the signer was built.
            Sign,
            /// The provider rejects a token that has not expired.
            Unauthorized,
        }

        for case in [
            RefreshDuring::Build,
            RefreshDuring::Sign,
            RefreshDuring::Unauthorized,
        ] {
            let clock = Arc::new(TestClock::new_at_secs(1_700_000_000));
            let store = Arc::new(MemoryUpstreamStore::default());
            let record = create_upstream(&store, "primary").await;
            let service = aead();
            let ttl = 600;
            let stored = store
                .store_oauth_tokens(
                    record.id,
                    record.revision,
                    encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + ttl),
                    false,
                )
                .await
                .unwrap();
            if matches!(case, RefreshDuring::Build) {
                let bundle = OAuthTokenBundle {
                    never_refresh: true,
                    ..stored
                        .oauth_credentials
                        .as_ref()
                        .unwrap()
                        .decrypt(&service, record.id.as_bytes())
                        .unwrap()
                };
                store
                    .store_oauth_tokens(
                        record.id,
                        stored.revision,
                        EncryptedOAuthTokens::encrypt(&service, &bundle, record.id.as_bytes())
                            .unwrap(),
                        true,
                    )
                    .await
                    .unwrap();
                store
                    .set_status(
                        record.id,
                        UpstreamStatusUpdate {
                            last_apply_error: Some(Some("status_401".to_owned())),
                            ..UpstreamStatusUpdate::default()
                        },
                    )
                    .await
                    .unwrap();
            }
            let handle = Arc::new(FailOnRelease {
                calls: AtomicU32::new(0),
                released: tokio::sync::Semaphore::new(0),
            });
            let factory = AnthropicOAuthSignerFactoryWithLazyRefresh::new(
                AnthropicOAuthSignerFactory::for_upstream_name(
                    store,
                    service,
                    "primary",
                    clock.clone(),
                ),
                handle.clone(),
                record.id,
            )
            .with_shared_refresh_state(new_refresh_locks(), new_forced_refresh_generations());
            let upstream = Upstream::AnthropicDirect { base_url: None };
            let signer = match case {
                RefreshDuring::Build => None,
                RefreshDuring::Sign | RefreshDuring::Unauthorized => {
                    Some(factory.build(&upstream).await.expect("token is valid"))
                }
            };
            if matches!(case, RefreshDuring::Sign) {
                clock.advance_secs(ttl);
            }
            let fails = || {
                let (factory, upstream, signer) =
                    (factory.clone(), upstream.clone(), signer.clone());
                async move {
                    let Some(signer) = signer else {
                        return factory.build(&upstream).await.is_err();
                    };
                    if matches!(case, RefreshDuring::Sign) {
                        sign_request(signer.as_ref(), shaped_request())
                            .await
                            .is_err()
                    } else {
                        matches!(
                            signer.on_unauthorized(&unauthorized_error()).await,
                            RetryDecision::Fail
                        )
                    }
                }
            };

            let mut requests = tokio::task::JoinSet::new();
            for _ in 0..10 {
                requests.spawn(fails());
            }
            // This runtime polls tasks in spawn order, so all ten requests wait for
            // the first refresh when it is released.
            let refresh = handle.clone();
            requests.spawn(async move {
                refresh.released.close();
                true
            });
            while let Some(failed) = requests.join_next().await {
                assert!(failed.unwrap(), "{case:?}");
            }
            assert_eq!(handle.calls.load(Ordering::SeqCst), 1, "{case:?}");

            assert!(fails().await, "{case:?}");
            assert_eq!(
                handle.calls.load(Ordering::SeqCst),
                2,
                "{case:?}: a later request starts its own refresh"
            );
        }
    }

    struct RefreshingLazyHandle {
        store: Arc<MemoryUpstreamStore>,
        aead: Arc<AeadService>,
        clock: ClockHandle,
        calls: AtomicU32,
    }

    impl RefreshingLazyHandle {
        fn call_count(&self) -> u32 {
            self.calls.load(Ordering::Relaxed)
        }
    }

    #[async_trait]
    impl LazyRefreshHandle for RefreshingLazyHandle {
        async fn refresh_one(&self, upstream_id: Uuid) -> Result<(), LazyRefreshError> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let token = if call == 1 {
                "refreshed-access-token".to_owned()
            } else {
                format!("refreshed-access-token-{call}")
            };
            let record = self
                .store
                .get_by_id(upstream_id)
                .await
                .map_err(lazy_refresh_error)?
                .ok_or_else(|| LazyRefreshError::Failed {
                    reason: "oauth upstream not found".to_owned(),
                })?;
            self.store
                .store_oauth_tokens(
                    record.id,
                    record.revision,
                    encrypted_tokens_with_access_token(
                        &self.aead,
                        record.id,
                        &token,
                        now_secs(self.clock.as_ref()) + 600,
                    ),
                    false,
                )
                .await
                .map_err(lazy_refresh_error)?;
            Ok(())
        }
    }

    fn lazy_refresh_error(source: StorageError) -> LazyRefreshError {
        LazyRefreshError::Failed {
            reason: source.to_string(),
        }
    }

    fn unauthorized_error() -> UpstreamError {
        UpstreamError::Unauthorized {
            status: StatusCode::UNAUTHORIZED,
            body: None,
        }
    }

    async fn create_upstream(store: &MemoryUpstreamStore, name: &str) -> UpstreamRecord {
        store
            .create(UpstreamCreate {
                vertex: None,
                vertex_credential_type: None,
                vertex_quota_project_id: None,
                id: UpstreamRecordId::new_v4(),
                name: name.to_owned(),
                kind: UpstreamKind::AnthropicOauth,
                base_url: None,
                api_key_ciphertext: None,
                oauth_tokens: None,
                warmup_enabled: false,
                warmup_dialect_plugin: None,
                workspace_id: None,
                api_key_access: None,
            })
            .await
            .unwrap()
    }

    fn encrypted_tokens(
        aead: &AeadService,
        upstream_id: UpstreamRecordId,
        expires_at_unix_secs: u64,
    ) -> EncryptedOAuthTokens {
        encrypted_tokens_with_access_token(aead, upstream_id, "access-token", expires_at_unix_secs)
    }

    fn encrypted_tokens_with_access_token(
        aead: &AeadService,
        upstream_id: UpstreamRecordId,
        access_token: &str,
        expires_at_unix_secs: u64,
    ) -> EncryptedOAuthTokens {
        EncryptedOAuthTokens::encrypt(
            aead,
            &OAuthTokenBundle {
                oauth_profile: Default::default(),
                access_token: access_token.to_owned(),
                refresh_token: "refresh-token".to_owned(),
                account_id: None,
                project_id: None,
                expires_at_unix_secs,
                issued_at_unix_secs: None,
                refresh_token_expires_at_unix_secs: None,
                scopes: vec!["messages".to_owned()],
                never_refresh: false,
                muse: None,
            },
            upstream_id.as_bytes(),
        )
        .unwrap()
    }

    fn shaped_request() -> ShapedRequest {
        let ctx = DialectShapeContext {
            request_id: "req-1".to_owned(),
            downstream_headers: HeaderMap::new(),
            method: Method::POST,
            path: "/v1/messages".to_owned(),
            query: None,
            body_bytes: Bytes::from_static(b"{}"),
        };
        let principal = cc_lb_domain::Principal {
            id: "principal".to_owned(),
            kind: cc_lb_domain::PrincipalKind::OAuthSubject,
        };
        shape_request(
            &DirectDialect,
            &ctx,
            &Upstream::AnthropicDirect { base_url: None },
            &principal,
        )
        .unwrap()
    }

    struct DirectDialect;

    impl UpstreamDialect for DirectDialect {
        fn shape(
            &self,
            _context: &DialectShapeContext,
            _upstream: &Upstream,
            _principal: &cc_lb_domain::Principal,
            builder: &mut ShapedRequestBuilder,
        ) -> Result<ShapedRequest, DialectError> {
            let mut headers = HeaderMap::new();
            headers.insert(USER_AGENT, HeaderValue::from_static("test-agent"));
            Ok(builder.shaped_request(
                Url::parse("https://api.anthropic.com/v1/messages").unwrap(),
                Method::POST,
                headers,
                Bytes::from_static(b"{}"),
            ))
        }
    }

    fn aead() -> Arc<AeadService> {
        Arc::new(AeadService::from_master_key([7; 32]))
    }

    fn test_clock() -> ClockHandle {
        Arc::new(TestClock::new_at_secs(1_700_000_000))
    }

    async fn build_error(factory: &AnthropicOAuthSignerFactory) -> SignerError {
        match factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
        {
            Ok(_) => panic!("expected signer build error"),
            Err(error) => error,
        }
    }

    fn conflict(message: &str) -> StorageError {
        StorageError::Conflict {
            message: message.to_owned(),
        }
    }

    #[tokio::test]
    async fn persisted_refreshable_signer_persists_status_401_only_after_retry_unauthorized() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let refresh_handle = Arc::new(RefreshingLazyHandle {
            store: store.clone(),
            aead: service.clone(),
            clock: clock.clone(),
            calls: AtomicU32::new(0),
        });
        let base = AnthropicOAuthSignerFactory::for_upstream_name(
            store.clone(),
            service,
            "primary",
            clock,
        );
        let factory =
            AnthropicOAuthSignerFactoryWithLazyRefresh::new(base, refresh_handle, record.id);
        let signer = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap();

        let new_signer = match signer.on_unauthorized(&unauthorized_error()).await {
            RetryDecision::Refresh { new_signer } => new_signer,
            RetryDecision::Fail => panic!("persisted signer did not refresh on unauthorized"),
        };

        // Before the retried upstream call fails (e.g. retry succeeded with 200), nothing is persisted.
        assert_eq!(
            store
                .get_by_id(record.id)
                .await
                .unwrap()
                .unwrap()
                .last_apply_error,
            None
        );

        new_signer
            .on_retry_unauthorized(&unauthorized_error())
            .await;

        let updated = store.get_by_id(record.id).await.unwrap().unwrap();
        assert_eq!(updated.last_apply_error.as_deref(), Some("status_401"));
        let err = match factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
        {
            Ok(_) => panic!("expected signer build error after status_401"),
            Err(err) => err,
        };
        assert!(matches!(err, SignerError::MissingCredentials { .. }));
    }

    #[tokio::test]
    async fn persisted_refreshable_signer_generation_guard_ignores_reconnected_credential() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let refresh_handle = Arc::new(RefreshingLazyHandle {
            store: store.clone(),
            aead: service.clone(),
            clock: clock.clone(),
            calls: AtomicU32::new(0),
        });
        let base = AnthropicOAuthSignerFactory::for_upstream_name(
            store.clone(),
            service.clone(),
            "primary",
            clock.clone(),
        );
        let factory =
            AnthropicOAuthSignerFactoryWithLazyRefresh::new(base, refresh_handle, record.id);
        let signer = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap();

        let new_signer = match signer.on_unauthorized(&unauthorized_error()).await {
            RetryDecision::Refresh { new_signer } => new_signer,
            RetryDecision::Fail => panic!("persisted signer did not refresh on unauthorized"),
        };

        // Reconnect replaces the credential before the retry response completes.
        let current = store.get_by_id(record.id).await.unwrap().unwrap();
        let reconnected = store
            .store_oauth_tokens(
                current.id,
                current.revision,
                encrypted_tokens_with_access_token(
                    &service,
                    record.id,
                    "reconnected-access-token",
                    now_secs(clock.as_ref()) + 1200,
                ),
                false,
            )
            .await
            .unwrap();

        new_signer
            .on_retry_unauthorized(&unauthorized_error())
            .await;

        let latest = store.get_by_id(record.id).await.unwrap().unwrap();
        assert_eq!(
            latest.oauth_token_generation,
            reconnected.oauth_token_generation
        );
        assert_eq!(latest.last_apply_error, None);
        let rebuilt = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap();
        let signed = sign_request(rebuilt.as_ref(), shaped_request())
            .await
            .unwrap();
        assert_eq!(
            signed
                .headers()
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer reconnected-access-token")
        );
    }

    #[tokio::test]
    async fn lazy_refresh_signer_expired_token_presend_then_unauthorized_forces_second_refresh_and_persists_status_401()
     {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref())),
                false,
            )
            .await
            .unwrap();
        let refresh_handle = Arc::new(RefreshingLazyHandle {
            store: store.clone(),
            aead: service.clone(),
            clock: clock.clone(),
            calls: AtomicU32::new(0),
        });
        let base = AnthropicOAuthSignerFactory::for_upstream_name(
            store.clone(),
            service,
            "primary",
            clock,
        );
        let factory = AnthropicOAuthSignerFactoryWithLazyRefresh::new(
            base,
            refresh_handle.clone(),
            record.id,
        );
        let signer = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap();

        let signed = sign_request(signer.as_ref(), shaped_request())
            .await
            .unwrap();
        assert_eq!(
            signed
                .headers()
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer refreshed-access-token")
        );
        assert_eq!(refresh_handle.call_count(), 1);

        let RetryDecision::Refresh { new_signer } =
            signer.on_unauthorized(&unauthorized_error()).await
        else {
            panic!("401 after expired pre-send refresh must force a second refresh");
        };
        assert_eq!(refresh_handle.call_count(), 2);
        let retry_signed = sign_request(new_signer.as_ref(), shaped_request())
            .await
            .unwrap();
        assert_eq!(
            retry_signed
                .headers()
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer refreshed-access-token-2")
        );
        assert_eq!(
            store
                .get_by_id(record.id)
                .await
                .unwrap()
                .unwrap()
                .last_apply_error,
            None
        );

        new_signer
            .on_retry_unauthorized(&unauthorized_error())
            .await;
        let updated = store.get_by_id(record.id).await.unwrap().unwrap();
        assert_eq!(updated.last_apply_error.as_deref(), Some("status_401"));
    }

    #[tokio::test]
    async fn persisted_refreshable_signer_concurrent_winner_cancelled_loser_still_persists_status_401()
     {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let refresh_handle = Arc::new(RefreshingLazyHandle {
            store: store.clone(),
            aead: service.clone(),
            clock: clock.clone(),
            calls: AtomicU32::new(0),
        });
        let base = AnthropicOAuthSignerFactory::for_upstream_name(
            store.clone(),
            service,
            "primary",
            clock,
        );
        let shared_locks = new_refresh_locks();
        let shared_generations = new_forced_refresh_generations();
        let factory = AnthropicOAuthSignerFactoryWithLazyRefresh::new(
            base,
            refresh_handle.clone(),
            record.id,
        )
        .with_shared_refresh_state(shared_locks, shared_generations);

        let signer_winner = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap();
        let signer_loser = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap();

        let RetryDecision::Refresh {
            new_signer: winner_retry,
        } = signer_winner.on_unauthorized(&unauthorized_error()).await
        else {
            panic!("winner must force refresh");
        };
        drop(winner_retry);
        assert_eq!(refresh_handle.call_count(), 1);
        assert_eq!(
            store
                .get_by_id(record.id)
                .await
                .unwrap()
                .unwrap()
                .last_apply_error,
            None
        );

        let RetryDecision::Refresh {
            new_signer: loser_retry,
        } = signer_loser.on_unauthorized(&unauthorized_error()).await
        else {
            panic!("loser must reuse winner's token");
        };
        assert_eq!(refresh_handle.call_count(), 1);
        loser_retry
            .on_retry_unauthorized(&unauthorized_error())
            .await;

        let updated = store.get_by_id(record.id).await.unwrap().unwrap();
        assert_eq!(updated.last_apply_error.as_deref(), Some("status_401"));
    }

    /// The stored bearer is the only credential sent upstream: every header a
    /// client can carry a gateway key in is dropped, other metadata is not.
    #[tokio::test]
    async fn sign_strips_every_downstream_credential_header() {
        let signer = persisted_signer().await;
        let mut shaped = shaped_request();
        let headers = shaped.headers_mut();
        for name in ["authorization", "x-api-key", "x-goog-api-key", "api-key"] {
            headers.append(name, HeaderValue::from_static("downstream-credential"));
            headers.append(name, HeaderValue::from_static("downstream-credential-2"));
        }
        headers.insert("x-custom-trace", HeaderValue::from_static("keep-me"));

        let signed = sign_request(signer.as_ref(), shaped).await.unwrap();

        for name in ["x-api-key", "x-goog-api-key", "api-key"] {
            assert!(!signed.headers().contains_key(name), "{name} was forwarded");
        }
        assert_eq!(
            signed
                .headers()
                .get_all(AUTHORIZATION)
                .iter()
                .collect::<Vec<_>>(),
            ["Bearer access-token"]
        );
        assert_eq!(signed.headers()["x-custom-trace"], "keep-me");
    }

    #[tokio::test]
    async fn sign_strips_request_id_and_preserves_other_headers() {
        let clock = test_clock();
        let store = Arc::new(MemoryUpstreamStore::default());
        let record = create_upstream(&store, "primary").await;
        let service = aead();
        store
            .store_oauth_tokens(
                record.id,
                record.revision,
                encrypted_tokens(&service, record.id, now_secs(clock.as_ref()) + 600),
                false,
            )
            .await
            .unwrap();
        let factory =
            AnthropicOAuthSignerFactory::for_upstream_name(store, service, "primary", clock);
        let signer = factory
            .build(&Upstream::AnthropicDirect { base_url: None })
            .await
            .unwrap();

        let mut shaped = shaped_request();
        shaped
            .headers_mut()
            .insert("request-id", HeaderValue::from_static("req-inbound-1"));
        shaped
            .headers_mut()
            .insert("x-custom-trace", HeaderValue::from_static("keep-me"));

        let signed = sign_request(signer.as_ref(), shaped).await.unwrap();
        assert!(!signed.headers().contains_key("request-id"));
        assert_eq!(
            signed
                .headers()
                .get("x-custom-trace")
                .and_then(|value| value.to_str().ok()),
            Some("keep-me")
        );
    }

    fn now_secs(clock: &dyn Clock) -> u64 {
        unix_secs(clock.now())
    }
}
