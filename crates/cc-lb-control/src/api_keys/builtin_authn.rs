use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use cc_lb_oidc::FederatedTokenError;
use cc_lb_storage_api::{
    KeyStatus, PrincipalKind, PrincipalStore, StorageError, StoredApiKeyRecord,
};

use crate::api_keys::{
    key_store::{KeyStore, KeyStoreError},
    principal_view::{PrincipalStatus, PrincipalView},
    secret,
};
use cc_lb_clock::{ClockHandle, unix_secs};

pub const FEDERATED_SUBJECT_PREFIX: &str = "fed:";

pub fn is_federated_subject_id(key_id: &str) -> bool {
    key_id.starts_with(FEDERATED_SUBJECT_PREFIX)
}

pub fn federated_subject_id(principal_id: &str) -> String {
    format!("{FEDERATED_SUBJECT_PREFIX}{principal_id}")
}

pub fn synthetic_federated_key_record(
    subject_id: &str,
    label: String,
    issued_at_unix_secs: u64,
    expires_at_unix_secs: Option<u64>,
) -> StoredApiKeyRecord {
    StoredApiKeyRecord {
        label,
        issued_at_unix_secs,
        revoked_at_unix_secs: None,
        key_hash_b64: subject_id.to_owned(),
        verify_hash: [0u8; 32],
        secret_salt: [0u8; 16],
        limit_overrides: Vec::new(),
        status: KeyStatus::Active,
        expires_at_unix_secs,
        last_4: "jwt".to_owned(),
        description: None,
        index_hash: [0u8; 32],
    }
}

pub type PrincipalMissRebindCallback =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

pub type PrincipalViewLoadCallback = Arc<dyn Fn() -> Arc<PrincipalView> + Send + Sync>;

pub type ProxyHeaderAuthCallback = Arc<
    dyn Fn(
            String,
            String,
            u64,
        ) -> Pin<Box<dyn Future<Output = Result<AuthnSuccess, BuiltinAuthError>> + Send>>
        + Send
        + Sync,
>;

#[derive(Clone)]
struct PrincipalMissFallback {
    store: Arc<dyn PrincipalStore>,
    on_miss: PrincipalMissRebindCallback,
    load_view: PrincipalViewLoadCallback,
}

const UNKNOWN_KID_RECONCILE_COOLDOWN: Duration = Duration::from_secs(5);
const UNKNOWN_KID_RECONCILE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Default)]
struct UnknownKidRefreshState {
    in_flight: Option<tokio::sync::watch::Receiver<bool>>,
    last_finished: Option<tokio::time::Instant>,
}

struct UnknownKidRefreshGuard<'a> {
    state: &'a std::sync::Mutex<UnknownKidRefreshState>,
    tx: tokio::sync::watch::Sender<bool>,
}

impl Drop for UnknownKidRefreshGuard<'_> {
    fn drop(&mut self) {
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.in_flight = None;
            guard.last_finished = Some(tokio::time::Instant::now());
        }
        let _ = self.tx.send(true);
    }
}

#[derive(Clone)]
pub struct BuiltinAuthn {
    key_store: Arc<KeyStore>,
    clock: ClockHandle,
    principal_miss_fallback: Arc<OnceLock<PrincipalMissFallback>>,
    unknown_kid_refresh: Arc<std::sync::Mutex<UnknownKidRefreshState>>,
    proxy_header_authenticator: Arc<OnceLock<ProxyHeaderAuthCallback>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FederatedAuthContext {
    pub kid: String,
    pub jti: String,
    pub rule_id: String,
    pub authority: String,
    pub ext_sub: String,
    pub exp: u64,
    pub principal_kind: PrincipalKind,
}

#[derive(Debug, Clone)]
pub struct AuthnSuccess {
    pub principal_id: String,
    pub key_id: String,
    pub record: StoredApiKeyRecord,
    pub last_4: String,
    pub api_key: Option<String>,
    pub federation: Option<FederatedAuthContext>,
    pub strip_proxy_headers: Arc<[http::HeaderName]>,
}

impl AuthnSuccess {
    /// Returns the managed API key ID when backed by an API key, or `None` for federated tokens.
    pub fn managed_api_key_id(&self) -> Option<&str> {
        self.federation.is_none().then_some(self.key_id.as_str())
    }
}

#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum BuiltinAuthError {
    #[error("missing x-api-key header")]
    MissingHeader,
    #[error("invalid api key format")]
    InvalidFormat,
    #[error("api key not found")]
    NotFound,
    #[error("api key signature mismatch")]
    SignatureMismatch,
    #[error("api key revoked")]
    KeyRevoked,
    #[error("api key expired")]
    Expired,
    #[error("principal not found")]
    PrincipalMissing,
    #[error("principal disabled")]
    PrincipalDisabled,
    #[error("access denied")]
    AccessDenied,
    #[error("api key storage unavailable")]
    Unavailable,
}

impl BuiltinAuthError {
    pub fn http_status(&self) -> u16 {
        match self {
            Self::Unavailable => 503,
            Self::PrincipalDisabled | Self::AccessDenied => 403,
            Self::MissingHeader
            | Self::InvalidFormat
            | Self::NotFound
            | Self::SignatureMismatch
            | Self::KeyRevoked
            | Self::Expired
            | Self::PrincipalMissing => 401,
        }
    }
}

impl BuiltinAuthn {
    pub fn new(key_store: Arc<KeyStore>, clock: ClockHandle) -> Self {
        Self {
            key_store,
            clock,
            principal_miss_fallback: Arc::new(OnceLock::new()),
            unknown_kid_refresh: Arc::new(std::sync::Mutex::new(UnknownKidRefreshState::default())),
            proxy_header_authenticator: Arc::new(OnceLock::new()),
        }
    }

    pub fn set_proxy_header_authenticator(&self, callback: ProxyHeaderAuthCallback) {
        let _ = self.proxy_header_authenticator.set(callback);
    }

    /// Registers a bounded storage lookup + view-rebind hook used only when a
    /// cryptographically verified federated `at+jwt` references a principal ID
    /// not yet present in the caller's in-memory [`PrincipalView`] (e.g., cross-replica
    /// JIT provisioning before the `NOTIFY` / reconcile tick lands).
    pub fn set_principal_miss_fallback(
        &self,
        store: Arc<dyn PrincipalStore>,
        on_miss: PrincipalMissRebindCallback,
        load_view: PrincipalViewLoadCallback,
    ) {
        let _ = self.principal_miss_fallback.set(PrincipalMissFallback {
            store,
            on_miss,
            load_view,
        });
    }

    pub async fn authenticate(
        &self,
        headers: &http::HeaderMap,
        view: &PrincipalView,
    ) -> Result<AuthnSuccess, BuiltinAuthError> {
        let mut success = self.authenticate_inner(headers, view).await?;
        success.strip_proxy_headers = Arc::from(view.strip_proxy_headers());
        Ok(success)
    }

    async fn authenticate_inner(
        &self,
        headers: &http::HeaderMap,
        view: &PrincipalView,
    ) -> Result<AuthnSuccess, BuiltinAuthError> {
        let explicit = extract_credential(headers);
        match explicit {
            Ok(input) if !is_real_credential_shape(input) => {
                if let Some(result) = self.try_authenticate_proxy_header(headers, view).await {
                    return result;
                }
            }
            Err(BuiltinAuthError::MissingHeader) => {
                if let Some(result) = self.try_authenticate_proxy_header(headers, view).await {
                    return result;
                }
                return Err(BuiltinAuthError::MissingHeader);
            }
            Err(err) => return Err(err),
            Ok(_) => {}
        }
        let input = explicit?;
        if is_compact_jwt_candidate(input) {
            return self.authenticate_federated(input, view).await;
        }

        let (parsed_key_id, secret_bytes) =
            secret::parse(input).map_err(|_| BuiltinAuthError::InvalidFormat)?;
        let index_hash = secret::compute_index_hash(&secret_bytes);
        let (principal_id, key_id_storage, record) = self
            .key_store
            .lookup_by_index_hash(&index_hash)
            .await
            .map_err(map_lookup_error)?
            .ok_or(BuiltinAuthError::NotFound)?;

        if parsed_key_id != key_id_storage {
            return Err(BuiltinAuthError::NotFound);
        }
        if !secret::verify_secret(&secret_bytes, &record.verify_hash, &record.secret_salt) {
            return Err(BuiltinAuthError::SignatureMismatch);
        }
        match record.status {
            KeyStatus::Active => {}
            KeyStatus::Revoked => return Err(BuiltinAuthError::KeyRevoked),
        }
        if let Some(expires_at_unix_secs) = record.expires_at_unix_secs {
            let now = unix_secs(self.clock.now());
            if now > expires_at_unix_secs {
                return Err(BuiltinAuthError::Expired);
            }
        }

        verify_principal_active(view, &principal_id)?;

        let last_4 = record.last_4.clone();
        Ok(AuthnSuccess {
            principal_id,
            key_id: key_id_storage,
            record,
            last_4,
            api_key: Some(input.to_owned()),
            federation: None,
            strip_proxy_headers: Arc::from([]),
        })
    }

    async fn try_refresh_view_on_unknown_kid(
        &self,
        fallback: &PrincipalMissFallback,
    ) -> Option<Arc<PrincipalView>> {
        enum Role<'a> {
            Leader(UnknownKidRefreshGuard<'a>),
            Waiter(tokio::sync::watch::Receiver<bool>),
            Cooldown,
        }

        let role = {
            let mut guard = self
                .unknown_kid_refresh
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(rx) = guard.in_flight.clone() {
                Role::Waiter(rx)
            } else if guard
                .last_finished
                .is_some_and(|finished| {
                    tokio::time::Instant::now().saturating_duration_since(finished)
                        < UNKNOWN_KID_RECONCILE_COOLDOWN
                })
            {
                Role::Cooldown
            } else {
                let (tx, rx) = tokio::sync::watch::channel(false);
                guard.in_flight = Some(rx);
                Role::Leader(UnknownKidRefreshGuard {
                    state: &self.unknown_kid_refresh,
                    tx,
                })
            }
        };

        match role {
            Role::Cooldown => None,
            Role::Waiter(mut rx) => {
                let _ = tokio::time::timeout(
                    UNKNOWN_KID_RECONCILE_TIMEOUT,
                    rx.wait_for(|done| *done),
                )
                .await;
                Some((fallback.load_view)())
            }
            Role::Leader(_guard) => {
                let _ = tokio::time::timeout(UNKNOWN_KID_RECONCILE_TIMEOUT, (fallback.on_miss)())
                    .await;
                drop(_guard);
                Some((fallback.load_view)())
            }
        }
    }

    async fn authenticate_federated(
        &self,
        token: &str,
        view: &PrincipalView,
    ) -> Result<AuthnSuccess, BuiltinAuthError> {
        let verifier = view
            .federation_verifier()
            .ok_or(BuiltinAuthError::InvalidFormat)?;
        let now = unix_secs(self.clock.now());
        let mut refreshed_view_slot: Option<Arc<PrincipalView>> = None;
        let verified = match verifier.verify_at(token, now) {
            Ok(verified) => verified,
            Err(FederatedTokenError::UnknownKid) => {
                if let Some(fallback) = self.principal_miss_fallback.get()
                    && let Some(next_view) = self.try_refresh_view_on_unknown_kid(fallback).await
                {
                    let next_verifier = next_view
                        .federation_verifier()
                        .ok_or(BuiltinAuthError::InvalidFormat)?;
                    let verified = next_verifier
                        .verify_at(token, now)
                        .map_err(map_federated_error)?;
                    refreshed_view_slot = Some(next_view);
                    verified
                } else {
                    return Err(BuiltinAuthError::SignatureMismatch);
                }
            }
            Err(err) => return Err(map_federated_error(err)),
        };
        let active_view = refreshed_view_slot.as_deref().unwrap_or(view);
        let principal_id = verified.claims.sub;
        let principal_kind = match verify_principal_active(active_view, &principal_id) {
            Ok(kind) => kind,
            Err(BuiltinAuthError::PrincipalMissing) => {
                if let Some(fallback) = self.principal_miss_fallback.get() {
                    let parsed_id = uuid::Uuid::parse_str(&principal_id)
                        .map_err(|_| BuiltinAuthError::PrincipalMissing)?;
                    let recovered = tokio::time::timeout(Duration::from_secs(2), async {
                        match fallback.store.get_by_id(parsed_id).await {
                            Ok(Some(rec)) => {
                                if !rec.enabled || rec.deleted_at_unix_secs.is_some() {
                                    return Err(BuiltinAuthError::PrincipalDisabled);
                                }
                                (fallback.on_miss)().await;
                                Ok(())
                            }
                            Ok(None) => Err(BuiltinAuthError::PrincipalMissing),
                            Err(_) => Err(BuiltinAuthError::Unavailable),
                        }
                    })
                    .await;
                    match recovered {
                        Ok(Ok(())) => {
                            let refreshed_view = (fallback.load_view)();
                            match verify_principal_active(&refreshed_view, &principal_id) {
                                Ok(kind) => kind,
                                Err(BuiltinAuthError::PrincipalDisabled) => {
                                    return Err(BuiltinAuthError::PrincipalDisabled);
                                }
                                Err(BuiltinAuthError::PrincipalMissing) => {
                                    return Err(BuiltinAuthError::Unavailable);
                                }
                                Err(other) => return Err(other),
                            }
                        }
                        Ok(Err(err)) => return Err(err),
                        Err(_) => return Err(BuiltinAuthError::Unavailable),
                    }
                } else {
                    return Err(BuiltinAuthError::PrincipalMissing);
                }
            }
            Err(other) => return Err(other),
        };

        let synthetic_key_id = federated_subject_id(&principal_id);
        let record = synthetic_federated_key_record(
            &synthetic_key_id,
            format!("federated:{}", verified.claims.rule_id),
            verified.claims.iat,
            Some(verified.claims.exp),
        );

        Ok(AuthnSuccess {
            principal_id,
            key_id: synthetic_key_id,
            record,
            last_4: "jwt".to_owned(),
            api_key: None,
            federation: Some(FederatedAuthContext {
                kid: verified.kid,
                jti: verified.claims.jti,
                rule_id: verified.claims.rule_id,
                authority: verified.claims.authority,
                ext_sub: verified.claims.ext_sub,
                exp: verified.claims.exp,
                principal_kind,
            }),
            strip_proxy_headers: Arc::from([]),
        })
    }

    async fn try_authenticate_proxy_header(
        &self,
        headers: &http::HeaderMap,
        view: &PrincipalView,
    ) -> Option<Result<AuthnSuccess, BuiltinAuthError>> {
        let configured_headers = view.proxy_auth_headers();
        if configured_headers.is_empty() {
            return None;
        }
        let mut matched: Option<(&str, &str)> = None;
        for header_name in configured_headers {
            let value = match single_distinct_header(headers, header_name) {
                Ok(Some(v)) => v.trim(),
                Ok(None) => continue,
                Err(_) => return Some(Err(BuiltinAuthError::InvalidFormat)),
            };
            if value.is_empty() {
                continue;
            }
            if matched.is_some() {
                return Some(Err(BuiltinAuthError::InvalidFormat));
            }
            matched = Some((header_name.as_str(), value));
        }
        let (header_name, raw_token) = matched?;
        let authenticator = self.proxy_header_authenticator.get()?;
        Some(
            authenticator(
                header_name.to_owned(),
                raw_token.to_owned(),
                view.federation_fingerprint(),
            )
            .await,
        )
    }
}

fn verify_principal_active(
    view: &PrincipalView,
    principal_id: &str,
) -> Result<PrincipalKind, BuiltinAuthError> {
    let spec = view
        .get(principal_id)
        .ok_or(BuiltinAuthError::PrincipalMissing)?;
    if view.principal_status(principal_id) != PrincipalStatus::Active {
        return Err(BuiltinAuthError::PrincipalDisabled);
    }
    Ok(spec.principal_kind())
}

fn is_compact_jwt_candidate(input: &str) -> bool {
    !input.starts_with("cclb_")
        && !input.starts_with("sk-")
        && input.as_bytes().iter().filter(|b| **b == b'.').count() == 2
}

fn map_federated_error(error: FederatedTokenError) -> BuiltinAuthError {
    match error {
        FederatedTokenError::Expired => BuiltinAuthError::Expired,
        FederatedTokenError::Malformed | FederatedTokenError::UnsupportedHeader => {
            BuiltinAuthError::InvalidFormat
        }
        FederatedTokenError::UnknownKid
        | FederatedTokenError::SignatureMismatch
        | FederatedTokenError::NotYetValid
        | FederatedTokenError::IssuerMismatch
        | FederatedTokenError::InvalidClaims
        | FederatedTokenError::SigningFailed => BuiltinAuthError::SignatureMismatch,
    }
}

fn single_distinct_header<'a>(
    headers: &'a http::HeaderMap,
    name: impl http::header::AsHeaderName,
) -> Result<Option<&'a str>, BuiltinAuthError> {
    let mut selected: Option<&'a str> = None;
    for value in headers.get_all(name) {
        let s = value
            .to_str()
            .map_err(|_| BuiltinAuthError::InvalidFormat)?;
        if let Some(prev) = selected {
            if prev != s {
                return Err(BuiltinAuthError::InvalidFormat);
            }
        } else {
            selected = Some(s);
        }
    }
    Ok(selected)
}

fn is_real_credential_shape(value: &str) -> bool {
    is_compact_jwt_candidate(value) || value.starts_with("cclb_") || value.starts_with("sk-cclb-")
}

fn is_real_secondary_conflict(primary: &str, secondary: &str) -> bool {
    is_compact_jwt_candidate(primary) || is_real_credential_shape(secondary)
}

fn parse_bearer_credential(value: &str) -> Option<&str> {
    let trimmed = value.trim_start_matches(' ');
    let (scheme, rest) = trimmed.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("Bearer") {
        return None;
    }
    let credential = rest.trim_start_matches(' ');
    (!credential.is_empty()).then_some(credential)
}

fn extract_credential(headers: &http::HeaderMap) -> Result<&str, BuiltinAuthError> {
    let x_api_key = single_distinct_header(headers, "x-api-key")?;
    let x_goog_api_key = single_distinct_header(headers, "x-goog-api-key")?;
    let primary = match (x_api_key, x_goog_api_key) {
        (Some(a), Some(b)) if a != b && is_real_secondary_conflict(a, b) => {
            return Err(BuiltinAuthError::InvalidFormat);
        }
        (Some(a), _) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };

    let authorization = single_distinct_header(headers, http::header::AUTHORIZATION)?;
    let bearer = authorization.and_then(parse_bearer_credential);

    if let (Some(primary_cred), Some(bearer_cred)) = (primary, bearer)
        && primary_cred != bearer_cred
        && is_real_secondary_conflict(primary_cred, bearer_cred)
    {
        return Err(BuiltinAuthError::InvalidFormat);
    }

    if let Some(primary_cred) = primary {
        return Ok(primary_cred);
    }

    bearer.ok_or(BuiltinAuthError::MissingHeader)
}

fn map_lookup_error(error: KeyStoreError) -> BuiltinAuthError {
    match error {
        KeyStoreError::Storage(
            StorageError::Unavailable { .. } | StorageError::Transient { .. },
        ) => BuiltinAuthError::Unavailable,
        KeyStoreError::Storage(_) => BuiltinAuthError::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use cc_lb_storage_api::{ApiKeyMutation, IssueParams, ManagedKeyStore, StorageResult};
    use http::{HeaderMap, HeaderValue};

    use super::*;

    #[tokio::test]
    async fn authenticates_valid_key() {
        let generated = secret::generate_new();
        let record = active_record(&generated);
        let (authn, store) = api_key_authn(LookupAction::Return(Box::new(Some((
            "principal-1".to_owned(),
            generated.key_id.clone(),
            record.clone(),
        )))));

        let success = authn
            .authenticate(
                &headers(generated.plaintext.expose()),
                &principal_view(true),
            )
            .await
            .expect("generated key authenticates");

        assert_eq!(success.principal_id, "principal-1");
        assert_eq!(success.key_id, generated.key_id);
        assert_eq!(success.last_4, generated.last_4);
        assert_eq!(
            success.api_key.as_deref(),
            Some(generated.plaintext.expose())
        );
        assert_eq!(
            *store.seen_index_hash.lock().unwrap(),
            Some(record.index_hash)
        );
    }

    #[tokio::test]
    async fn bearer_happy_path() {
        let generated = secret::generate_new();
        let record = active_record(&generated);
        let (authn, store) = api_key_authn(LookupAction::Return(Box::new(Some((
            "principal-1".to_owned(),
            generated.key_id.clone(),
            record.clone(),
        )))));
        let bearer = format!("Bearer {}", generated.plaintext.expose());

        let success = authn
            .authenticate(&authorization_headers(&bearer), &principal_view(true))
            .await
            .expect("generated bearer key authenticates");

        assert_eq!(success.principal_id, "principal-1");
        assert_eq!(
            success.api_key.as_deref(),
            Some(generated.plaintext.expose())
        );
        assert_eq!(
            *store.seen_index_hash.lock().unwrap(),
            Some(record.index_hash)
        );
    }

    #[tokio::test]
    async fn bearer_lowercase_scheme() {
        let generated = secret::generate_new();
        let record = active_record(&generated);
        let (authn, _store) = api_key_authn(LookupAction::Return(Box::new(Some((
            "principal-1".to_owned(),
            generated.key_id.clone(),
            record,
        )))));
        let bearer = format!("bearer {}", generated.plaintext.expose());

        let success = authn
            .authenticate(&authorization_headers(&bearer), &principal_view(true))
            .await
            .expect("lowercase bearer scheme authenticates");

        assert_eq!(success.principal_id, "principal-1");
        assert_eq!(
            success.api_key.as_deref(),
            Some(generated.plaintext.expose())
        );
    }

    #[tokio::test]
    async fn bearer_invalid_format() {
        let (authn, _store) = api_key_authn(LookupAction::Return(Box::new(None)));

        let error = authn_error(
            authn
                .authenticate(
                    &authorization_headers("Bearer not-a-cclb-key"),
                    &principal_view(true),
                )
                .await,
        );

        assert_eq!(error, BuiltinAuthError::InvalidFormat);
    }

    #[tokio::test]
    async fn xapikey_wins_over_authorization() {
        let generated = secret::generate_new();
        let record = active_record(&generated);
        let (authn, _store) = api_key_authn(LookupAction::Return(Box::new(Some((
            "principal-1".to_owned(),
            generated.key_id.clone(),
            record,
        )))));

        let success = authn
            .authenticate(
                &headers_with_x_api_key_and_authorization(
                    generated.plaintext.expose(),
                    "Bearer junk",
                ),
                &principal_view(true),
            )
            .await
            .expect("x-api-key authenticates when authorization is junk");

        assert_eq!(success.principal_id, "principal-1");
        assert_eq!(
            success.api_key.as_deref(),
            Some(generated.plaintext.expose())
        );
    }

    #[tokio::test]
    async fn google_api_key_header_authenticates() {
        let generated = secret::generate_new();
        let record = active_record(&generated);
        let (authn, _store) = api_key_authn(LookupAction::Return(Box::new(Some((
            "principal-1".to_owned(),
            generated.key_id.clone(),
            record,
        )))));

        let success = authn
            .authenticate(
                &headers_with_x_goog_api_key(generated.plaintext.expose()),
                &principal_view(true),
            )
            .await
            .expect("x-goog-api-key authenticates");

        assert_eq!(success.principal_id, "principal-1");
        assert_eq!(
            success.api_key.as_deref(),
            Some(generated.plaintext.expose())
        );
    }

    #[tokio::test]
    async fn neither_header_returns_missing() {
        let (authn, _store) = api_key_authn(LookupAction::Return(Box::new(None)));

        let error = authn_error(
            authn
                .authenticate(&HeaderMap::new(), &principal_view(true))
                .await,
        );

        assert_eq!(error, BuiltinAuthError::MissingHeader);
    }

    #[tokio::test]
    async fn storage_unavailable_returns_503() {
        let generated = secret::generate_new();
        let (authn, _store) = api_key_authn(LookupAction::Unavailable);

        let error = authn_error(
            authn
                .authenticate(
                    &headers(generated.plaintext.expose()),
                    &principal_view(true),
                )
                .await,
        );

        assert_eq!(error, BuiltinAuthError::Unavailable);
        assert_eq!(error.http_status(), 503);
    }

    #[tokio::test]
    async fn storage_transient_returns_503() {
        let generated = secret::generate_new();
        let (authn, _store) = api_key_authn(LookupAction::Transient);

        let error = authn_error(
            authn
                .authenticate(
                    &headers(generated.plaintext.expose()),
                    &principal_view(true),
                )
                .await,
        );

        assert_eq!(error, BuiltinAuthError::Unavailable);
        assert_eq!(error.http_status(), 503);
    }

    #[tokio::test]
    async fn missing_lookup_stays_401_not_found() {
        let generated = secret::generate_new();
        let (authn, _store) = api_key_authn(LookupAction::Return(Box::new(None)));

        let error = authn_error(
            authn
                .authenticate(
                    &headers(generated.plaintext.expose()),
                    &principal_view(true),
                )
                .await,
        );

        assert_eq!(error, BuiltinAuthError::NotFound);
        assert_eq!(error.http_status(), 401);
    }

    fn authn_error(result: Result<AuthnSuccess, BuiltinAuthError>) -> BuiltinAuthError {
        match result {
            Ok(_) => panic!("authentication unexpectedly succeeded"),
            Err(error) => error,
        }
    }

    fn api_key_authn(lookup: LookupAction) -> (BuiltinAuthn, Arc<StubManagedKeyStore>) {
        let store = Arc::new(StubManagedKeyStore::new(lookup));
        let authn = BuiltinAuthn::new(
            Arc::new(KeyStore::new(store.clone())),
            Arc::new(cc_lb_clock::SystemClock),
        );
        (authn, store)
    }

    fn principal_view(enabled: bool) -> PrincipalView {
        PrincipalView::for_tests(
            "principal-1",
            enabled,
            Vec::new(),
            Vec::new(),
            HashMap::new(),
        )
    }

    fn headers(api_key: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-api-key",
            HeaderValue::from_str(api_key).expect("test api key is a valid header value"),
        );
        headers
    }
    fn headers_with_x_goog_api_key(api_key: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-goog-api-key",
            HeaderValue::from_str(api_key).expect("test Google API key is a valid header value"),
        );
        headers
    }

    fn authorization_headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            "authorization",
            HeaderValue::from_str(value).expect("test authorization is a valid header value"),
        );
        headers
    }

    fn headers_with_x_api_key_and_authorization(api_key: &str, authorization: &str) -> HeaderMap {
        let mut headers = headers(api_key);
        headers.insert(
            "authorization",
            HeaderValue::from_str(authorization)
                .expect("test authorization is a valid header value"),
        );
        headers
    }

    fn active_record(generated: &secret::NewKeyOutput) -> StoredApiKeyRecord {
        StoredApiKeyRecord {
            key_hash_b64: generated.key_id.clone(),
            verify_hash: generated.verify_hash,
            secret_salt: generated.secret_salt,
            status: KeyStatus::Active,
            expires_at_unix_secs: Some(4_102_444_800),
            last_4: generated.last_4.clone(),
            index_hash: generated.index_hash,
            ..StoredApiKeyRecord::default()
        }
    }

    #[allow(clippy::large_enum_variant)]
    enum LookupAction {
        Return(Box<Option<(String, String, StoredApiKeyRecord)>>),
        Unavailable,
        Transient,
    }

    struct StubManagedKeyStore {
        lookup: Mutex<Option<LookupAction>>,
        seen_index_hash: Mutex<Option<[u8; 32]>>,
    }

    impl StubManagedKeyStore {
        fn new(lookup: LookupAction) -> Self {
            Self {
                lookup: Mutex::new(Some(lookup)),
                seen_index_hash: Mutex::new(None),
            }
        }
    }

    #[async_trait]
    impl ManagedKeyStore for StubManagedKeyStore {
        async fn issue(
            &self,
            _principal_id: &str,
            _key_id: &str,
            _params: IssueParams,
        ) -> StorageResult<StoredApiKeyRecord> {
            Err(unused_store_method("issue"))
        }

        async fn get(
            &self,
            _principal_id: &str,
            _key_id: &str,
        ) -> StorageResult<Option<StoredApiKeyRecord>> {
            Err(unused_store_method("get"))
        }

        async fn lookup_by_index_hash(
            &self,
            index_hash: &[u8; 32],
        ) -> StorageResult<Option<(String, String, StoredApiKeyRecord)>> {
            *self.seen_index_hash.lock().unwrap() = Some(*index_hash);
            match self
                .lookup
                .lock()
                .unwrap()
                .take()
                .expect("lookup action is configured")
            {
                LookupAction::Return(result) => Ok(*result),
                LookupAction::Unavailable => Err(StorageError::Unavailable {
                    message: "database temporarily unavailable".to_owned(),
                }),
                LookupAction::Transient => Err(StorageError::Transient {
                    retryable: false,
                    source: Box::new(io::Error::new(io::ErrorKind::TimedOut, "timeout")),
                }),
            }
        }

        async fn list_by_principal(
            &self,
            _principal_id: &str,
        ) -> StorageResult<Vec<StoredApiKeyRecord>> {
            Err(unused_store_method("list_by_principal"))
        }

        async fn list_all(&self) -> StorageResult<Vec<(String, String, StoredApiKeyRecord)>> {
            Err(unused_store_method("list_all"))
        }

        async fn update(
            &self,
            _principal_id: &str,
            _key_id: &str,
            _mutation: ApiKeyMutation,
        ) -> StorageResult<()> {
            Err(unused_store_method("update"))
        }

        async fn revoke_zero_secrets(
            &self,
            _principal_id: &str,
            _key_id: &str,
        ) -> StorageResult<()> {
            Err(unused_store_method("revoke_zero_secrets"))
        }
    }

    fn unused_store_method(method: &str) -> StorageError {
        StorageError::Fatal {
            message: format!("{method} is not used by builtin authn tests"),
        }
    }

    fn federated_claims(sub: &str, now: u64) -> cc_lb_oidc::FederatedAccessClaims {
        cc_lb_oidc::FederatedAccessClaims {
            iss: "cc-lb".to_owned(),
            sub: sub.to_owned(),
            jti: "jti-1".to_owned(),
            iat: now.saturating_sub(10),
            exp: now + 600,
            auth_kind: cc_lb_oidc::FEDERATED_AUTH_KIND.to_owned(),
            rule_id: "rule-1".to_owned(),
            authority: "https://accounts.google.com".to_owned(),
            ext_sub: "google-sub-123".to_owned(),
        }
    }

    fn principal_view_with_federation(
        enabled: bool,
        verifier: Arc<cc_lb_oidc::FederatedTokenVerifier>,
    ) -> PrincipalView {
        principal_view(enabled).with_federation_verifier(verifier)
    }

    #[tokio::test]
    async fn authenticates_valid_federated_jwt_across_headers() {
        use cc_lb_clock::Clock as _;
        let now = unix_secs(cc_lb_clock::SystemClock.now());
        let key_pair = cc_lb_oidc::FederatedSigningKeyPair::generate("kid-1".to_owned()).unwrap();
        let token = key_pair
            .sign(&federated_claims("principal-1", now))
            .unwrap();
        let mut keys = HashMap::new();
        keys.insert("kid-1".to_owned(), Arc::new(key_pair.verifying_key()));
        let verifier = Arc::new(cc_lb_oidc::FederatedTokenVerifier::with_keys("cc-lb", keys));
        let view = principal_view_with_federation(true, verifier);
        let (authn, store) = api_key_authn(LookupAction::Unavailable);

        for hdrs in [
            headers(&token),
            authorization_headers(&format!("Bearer {token}")),
            headers_with_x_goog_api_key(&token),
        ] {
            let success = authn
                .authenticate(&hdrs, &view)
                .await
                .expect("federated JWT authenticates without touching KeyStore");
            assert_eq!(success.principal_id, "principal-1");
            assert_eq!(success.key_id, "fed:principal-1");
            assert_eq!(success.last_4, "jwt");
            assert_eq!(success.api_key, None);
            assert_eq!(
                success.federation.as_ref().map(|f| f.jti.as_str()),
                Some("jti-1")
            );
        }
        assert!(store.seen_index_hash.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn federated_jwt_rejections() {
        use cc_lb_clock::Clock as _;
        let now = unix_secs(cc_lb_clock::SystemClock.now());
        let key_pair = cc_lb_oidc::FederatedSigningKeyPair::generate("kid-1".to_owned()).unwrap();
        let mut keys = HashMap::new();
        keys.insert("kid-1".to_owned(), Arc::new(key_pair.verifying_key()));
        let verifier = Arc::new(cc_lb_oidc::FederatedTokenVerifier::with_keys("cc-lb", keys));
        let (authn, _) = api_key_authn(LookupAction::Unavailable);

        // Disabled principal -> 403
        let valid_token = key_pair
            .sign(&federated_claims("principal-1", now))
            .unwrap();
        let err = authn_error(
            authn
                .authenticate(
                    &headers(&valid_token),
                    &principal_view_with_federation(false, Arc::clone(&verifier)),
                )
                .await,
        );
        assert_eq!(err, BuiltinAuthError::PrincipalDisabled);
        assert_eq!(err.http_status(), 403);

        // Deleted/missing principal -> 401
        let missing_token = key_pair
            .sign(&federated_claims("missing-principal", now))
            .unwrap();
        let err = authn_error(
            authn
                .authenticate(
                    &headers(&missing_token),
                    &principal_view_with_federation(true, Arc::clone(&verifier)),
                )
                .await,
        );
        assert_eq!(err, BuiltinAuthError::PrincipalMissing);
        assert_eq!(err.http_status(), 401);

        // Expired token -> 401 Expired
        let mut exp_claims = federated_claims("principal-1", now);
        exp_claims.exp = now.saturating_sub(1);
        let expired_token = key_pair.sign(&exp_claims).unwrap();
        let err = authn_error(
            authn
                .authenticate(
                    &headers(&expired_token),
                    &principal_view_with_federation(true, Arc::clone(&verifier)),
                )
                .await,
        );
        assert_eq!(err, BuiltinAuthError::Expired);

        // Retired/unknown kid -> 401
        let other_pair =
            cc_lb_oidc::FederatedSigningKeyPair::generate("kid-retired".to_owned()).unwrap();
        let retired_token = other_pair
            .sign(&federated_claims("principal-1", now))
            .unwrap();
        let err = authn_error(
            authn
                .authenticate(
                    &headers(&retired_token),
                    &principal_view_with_federation(true, Arc::clone(&verifier)),
                )
                .await,
        );
        assert_eq!(err, BuiltinAuthError::SignatureMismatch);

        // Wrong issuer -> 401
        let mut wrong_iss = federated_claims("principal-1", now);
        wrong_iss.iss = "other-issuer".to_owned();
        let wrong_iss_token = key_pair.sign(&wrong_iss).unwrap();
        let err = authn_error(
            authn
                .authenticate(
                    &headers(&wrong_iss_token),
                    &principal_view_with_federation(true, Arc::clone(&verifier)),
                )
                .await,
        );
        assert_eq!(err, BuiltinAuthError::SignatureMismatch);
    }

    #[tokio::test]
    async fn dual_header_credential_conflicts_and_identical_headers() {
        use cc_lb_clock::Clock as _;
        let now = unix_secs(cc_lb_clock::SystemClock.now());
        let key_pair = cc_lb_oidc::FederatedSigningKeyPair::generate("kid-1".to_owned()).unwrap();
        let jwt1 = key_pair
            .sign(&federated_claims("principal-1", now))
            .unwrap();
        let mut claims2 = federated_claims("principal-1", now);
        claims2.jti = "jti-2".to_owned();
        let jwt2 = key_pair.sign(&claims2).unwrap();

        let mut keys = HashMap::new();
        keys.insert("kid-1".to_owned(), Arc::new(key_pair.verifying_key()));
        let verifier = Arc::new(cc_lb_oidc::FederatedTokenVerifier::with_keys("cc-lb", keys));
        let view = principal_view_with_federation(true, verifier);

        let generated = secret::generate_new();
        let record = active_record(&generated);
        let (authn, _) = api_key_authn(LookupAction::Return(Box::new(Some((
            "principal-1".to_owned(),
            generated.key_id.clone(),
            record,
        )))));

        // 1. Conflicting x-api-key JWT vs Authorization Bearer static key -> InvalidFormat
        assert_eq!(
            authn_error(
                authn
                    .authenticate(
                        &headers_with_x_api_key_and_authorization(
                            &jwt1,
                            &format!("Bearer {}", generated.plaintext.expose()),
                        ),
                        &view,
                    )
                    .await
            ),
            BuiltinAuthError::InvalidFormat
        );

        // 2. Conflicting x-api-key JWT vs Authorization Bearer different JWT -> InvalidFormat
        assert_eq!(
            authn_error(
                authn
                    .authenticate(
                        &headers_with_x_api_key_and_authorization(&jwt1, &format!("Bearer {jwt2}")),
                        &view,
                    )
                    .await
            ),
            BuiltinAuthError::InvalidFormat
        );

        // 3. Conflicting x-api-key static key vs Authorization Bearer JWT -> InvalidFormat
        assert_eq!(
            authn_error(
                authn
                    .authenticate(
                        &headers_with_x_api_key_and_authorization(
                            generated.plaintext.expose(),
                            &format!("Bearer {jwt1}"),
                        ),
                        &view,
                    )
                    .await
            ),
            BuiltinAuthError::InvalidFormat
        );

        // 4. Duplicate differing x-api-key headers -> InvalidFormat
        let mut dup_headers = HeaderMap::new();
        dup_headers.append("x-api-key", jwt1.parse().unwrap());
        dup_headers.append("x-api-key", jwt2.parse().unwrap());
        assert_eq!(
            authn_error(authn.authenticate(&dup_headers, &view).await),
            BuiltinAuthError::InvalidFormat
        );

        // 5. Conflicting real x-api-key and x-goog-api-key -> InvalidFormat
        let mut cross_primary = HeaderMap::new();
        cross_primary.insert("x-api-key", jwt1.parse().unwrap());
        cross_primary.insert("x-goog-api-key", jwt2.parse().unwrap());
        assert_eq!(
            authn_error(authn.authenticate(&cross_primary, &view).await),
            BuiltinAuthError::InvalidFormat
        );

        let mut cross_static = HeaderMap::new();
        cross_static.insert("x-api-key", generated.plaintext.expose().parse().unwrap());
        cross_static.insert("x-goog-api-key", "cclb_other_key".parse().unwrap());
        assert_eq!(
            authn_error(authn.authenticate(&cross_static, &view).await),
            BuiltinAuthError::InvalidFormat
        );

        // 5b. Valid x-api-key with non-credential dummy x-goog-api-key + Bearer -> x-api-key still wins
        let mut dummy_secondary = HeaderMap::new();
        dummy_secondary.insert("x-api-key", generated.plaintext.expose().parse().unwrap());
        dummy_secondary.insert("x-goog-api-key", "client-google-secret".parse().unwrap());
        dummy_secondary.insert("authorization", "Bearer client-secret".parse().unwrap());
        let dummy_ok = authn
            .authenticate(&dummy_secondary, &view)
            .await
            .expect("dummy secondary headers should not conflict with real x-api-key");
        assert_eq!(dummy_ok.principal_id, "principal-1");

        // 6. Identical dual JWT headers -> succeeds
        let same_ok = authn
            .authenticate(
                &headers_with_x_api_key_and_authorization(&jwt1, &format!("Bearer {jwt1}")),
                &view,
            )
            .await
            .expect("identical dual JWT headers should succeed");
        assert_eq!(same_ok.principal_id, "principal-1");
        assert_eq!(same_ok.key_id, "fed:principal-1");
    }

    struct StubPrincipalStore {
        record: Option<cc_lb_storage_api::PrincipalRecord>,
    }

    #[async_trait]
    impl PrincipalStore for StubPrincipalStore {
        async fn create(
            &self,
            _input: cc_lb_storage_api::PrincipalCreate,
            _now_unix_secs: u64,
        ) -> StorageResult<cc_lb_storage_api::PrincipalRecord> {
            Err(unused_store_method("create"))
        }

        async fn get_by_id(
            &self,
            _id: uuid::Uuid,
        ) -> StorageResult<Option<cc_lb_storage_api::PrincipalRecord>> {
            Ok(self.record.clone())
        }

        async fn get_by_name(
            &self,
            _name: &str,
        ) -> StorageResult<Option<cc_lb_storage_api::PrincipalRecord>> {
            Err(unused_store_method("get_by_name"))
        }

        async fn list(
            &self,
            _offset: usize,
            _limit: usize,
            _include_deleted: bool,
        ) -> StorageResult<Vec<cc_lb_storage_api::PrincipalRecord>> {
            Err(unused_store_method("list"))
        }

        async fn count(&self, _include_deleted: bool) -> StorageResult<usize> {
            Err(unused_store_method("count"))
        }

        async fn update(
            &self,
            _id: uuid::Uuid,
            _expected_revision: u64,
            _update: cc_lb_storage_api::PrincipalUpdate,
            _now_unix_secs: u64,
        ) -> StorageResult<Option<cc_lb_storage_api::PrincipalRecord>> {
            Err(unused_store_method("update"))
        }

        async fn set_enabled(
            &self,
            _id: uuid::Uuid,
            _expected_revision: u64,
            _enabled: bool,
            _now_unix_secs: u64,
        ) -> StorageResult<Option<cc_lb_storage_api::PrincipalRecord>> {
            Err(unused_store_method("set_enabled"))
        }

        async fn soft_delete(
            &self,
            _id: uuid::Uuid,
            _expected_revision: u64,
            _now_unix_secs: u64,
        ) -> StorageResult<Option<cc_lb_storage_api::PrincipalRecord>> {
            Err(unused_store_method("soft_delete"))
        }
    }

    #[tokio::test]
    async fn principal_miss_fallback_checks_refreshed_serving_view_and_bounds_reconcile() {
        use cc_lb_clock::Clock as _;
        let now = unix_secs(cc_lb_clock::SystemClock.now());
        let target_uuid = uuid::Uuid::new_v4();
        let target_id = target_uuid.to_string();
        let key_pair = cc_lb_oidc::FederatedSigningKeyPair::generate("kid-1".to_owned()).unwrap();
        let token = key_pair.sign(&federated_claims(&target_id, now)).unwrap();
        let mut keys = HashMap::new();
        keys.insert("kid-1".to_owned(), Arc::new(key_pair.verifying_key()));
        let verifier = Arc::new(cc_lb_oidc::FederatedTokenVerifier::with_keys("cc-lb", keys));

        let initial_view = PrincipalView::for_tests(
            "unrelated-principal",
            true,
            Vec::new(),
            Vec::new(),
            HashMap::new(),
        )
        .with_federation_verifier(Arc::clone(&verifier));

        let db_record = cc_lb_storage_api::PrincipalRecord {
            id: target_uuid,
            name: target_id.clone(),
            kind: PrincipalKind::Human,
            allowed_models: Vec::new(),
            allowed_upstreams: Vec::new(),
            default_limits: Vec::new(),
            enabled: true,
            revision: 0,
            created_at_unix_secs: now,
            updated_at_unix_secs: now,
            deleted_at_unix_secs: None,
            router_terminal_strategy: Default::default(),
            cache_keepalive: None,
            openai_oauth_compat: None,
        };

        // 1. Reconcile completes but serving view still lacks the principal -> 503 Unavailable.
        let (authn_missing, _) = api_key_authn(LookupAction::Unavailable);
        let stale_view = Arc::new(initial_view);
        authn_missing.set_principal_miss_fallback(
            Arc::new(StubPrincipalStore {
                record: Some(db_record.clone()),
            }),
            Arc::new(|| Box::pin(async {})),
            {
                let stale_view = Arc::clone(&stale_view);
                Arc::new(move || Arc::clone(&stale_view))
            },
        );
        let err = authn_error(
            authn_missing
                .authenticate(&headers(&token), &stale_view)
                .await,
        );
        assert_eq!(err, BuiltinAuthError::Unavailable);
        assert_eq!(err.http_status(), 503);

        // 2. Reconcile publishes principal into refreshed view -> Ok.
        let (authn_ok, _) = api_key_authn(LookupAction::Unavailable);
        let refreshed_view = Arc::new(
            PrincipalView::for_tests(&target_id, true, Vec::new(), Vec::new(), HashMap::new())
                .with_federation_verifier(verifier),
        );
        let view_slot = Arc::new(std::sync::Mutex::new(Arc::clone(&stale_view)));
        authn_ok.set_principal_miss_fallback(
            Arc::new(StubPrincipalStore {
                record: Some(db_record.clone()),
            }),
            {
                let view_slot = Arc::clone(&view_slot);
                let refreshed_view = Arc::clone(&refreshed_view);
                Arc::new(move || {
                    let view_slot = Arc::clone(&view_slot);
                    let refreshed_view = Arc::clone(&refreshed_view);
                    Box::pin(async move {
                        *view_slot.lock().unwrap() = refreshed_view;
                    })
                })
            },
            {
                let view_slot = Arc::clone(&view_slot);
                Arc::new(move || Arc::clone(&view_slot.lock().unwrap()))
            },
        );
        let success = authn_ok
            .authenticate(&headers(&token), &stale_view)
            .await
            .expect("refreshed serving view authenticates");
        assert_eq!(success.principal_id, target_id);

        // 3. Reconcile exceeding 2s budget is bounded and returns 503 Unavailable.
        tokio::time::pause();
        let (authn_timeout, _) = api_key_authn(LookupAction::Unavailable);
        authn_timeout.set_principal_miss_fallback(
            Arc::new(StubPrincipalStore {
                record: Some(db_record),
            }),
            Arc::new(|| {
                Box::pin(async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                })
            }),
            Arc::new(move || Arc::clone(&stale_view)),
        );
        let stale_check = Arc::new(PrincipalView::for_tests(
            "unrelated",
            true,
            Vec::new(),
            Vec::new(),
            HashMap::new(),
        ));
        let stale_with_verifier =
            PrincipalView::for_tests("unrelated", true, Vec::new(), Vec::new(), HashMap::new())
                .with_federation_verifier(Arc::new(cc_lb_oidc::FederatedTokenVerifier::with_keys(
                    "cc-lb",
                    HashMap::from([("kid-1".to_owned(), Arc::new(key_pair.verifying_key()))]),
                )));
        drop(stale_check);
        let err = authn_error(
            authn_timeout
                .authenticate(&headers(&token), &stale_with_verifier)
                .await,
        );
        assert_eq!(err, BuiltinAuthError::Unavailable);
    }

    #[tokio::test]
    async fn bearer_header_normalizes_multiple_spaces_per_rfc6750() {
        let generated = secret::generate_new();
        let other = secret::generate_new();
        let (authn, _) = api_key_authn(LookupAction::Return(Box::new(Some((
            "principal-1".to_owned(),
            generated.key_id.clone(),
            active_record(&generated),
        )))));
        let view = principal_view(true);

        // 1. Standalone Authorization with multiple spaces after Bearer authenticates.
        let mut multi_space = HeaderMap::new();
        multi_space.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer   {}", generated.plaintext.expose())).unwrap(),
        );
        let ok = authn
            .authenticate(&multi_space, &view)
            .await
            .expect("multi-space Bearer header should authenticate");
        assert_eq!(ok.key_id, generated.key_id);

        // 2. Different secondary managed Bearer with multiple spaces is rejected as a conflict.
        let mut conflicting = HeaderMap::new();
        conflicting.insert(
            "x-api-key",
            HeaderValue::from_str(generated.plaintext.expose()).unwrap(),
        );
        conflicting.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer   {}", other.plaintext.expose())).unwrap(),
        );
        assert_eq!(
            authn_error(authn.authenticate(&conflicting, &view).await),
            BuiltinAuthError::InvalidFormat
        );

        // 3. Matching secondary federated JWT Bearer with multiple spaces is allowed.
        use cc_lb_clock::Clock as _;
        let now = unix_secs(cc_lb_clock::SystemClock.now());
        let key_pair = cc_lb_oidc::FederatedSigningKeyPair::generate("kid-1".to_owned()).unwrap();
        let jwt = key_pair
            .sign(&federated_claims("principal-1", now))
            .unwrap();
        let verifier = cc_lb_oidc::FederatedTokenVerifier::with_keys(
            "cc-lb",
            HashMap::from([("kid-1".to_owned(), Arc::new(key_pair.verifying_key()))]),
        );
        let fed_view = principal_view(true).with_federation_verifier(Arc::new(verifier));
        let mut matching = HeaderMap::new();
        matching.insert("x-api-key", HeaderValue::from_str(&jwt).unwrap());
        matching.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer   {jwt}")).unwrap(),
        );
        let auth_ok = authn
            .authenticate(&matching, &fed_view)
            .await
            .expect("matching multi-space federated JWT Bearer should authenticate");
        assert_eq!(auth_ok.principal_id, "principal-1");
    }

    #[tokio::test]
    async fn proxy_header_auth_precedence_is_fail_closed() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (authn, _) = api_key_authn(LookupAction::Return(Box::new(None)));
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = Arc::clone(&calls);
        authn.set_proxy_header_authenticator(Arc::new(move |hdr, tok, fp| {
            calls_cb.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                assert_eq!(hdr, "cf-access-jwt-assertion");
                assert_eq!(tok, "edge.jwt.token");
                assert_eq!(fp, 42);
                Ok(AuthnSuccess {
                    principal_id: "jit-user".to_owned(),
                    key_id: "fed:jit-user".to_owned(),
                    record: synthetic_federated_key_record(
                        "fed:jit-user",
                        "fed".to_owned(),
                        1,
                        Some(99),
                    ),
                    last_4: "jwt".to_owned(),
                    api_key: None,
                    federation: None,
                    strip_proxy_headers: Arc::from([]),
                })
            })
        }));

        let view = principal_view(true).with_proxy_auth_headers(
            vec![http::HeaderName::from_static("cf-access-jwt-assertion")],
            42,
        );

        // 1. Missing primary key + valid proxy header -> authenticates via callback.
        let mut h = HeaderMap::new();
        h.insert(
            "cf-access-jwt-assertion",
            HeaderValue::from_static("edge.jwt.token"),
        );
        let res = authn
            .authenticate(&h, &view)
            .await
            .expect("no-key proxy header");
        assert_eq!(res.principal_id, "jit-user");

        // 2. Placeholder dummy x-api-key + valid proxy header -> authenticates via callback.
        h.insert("x-api-key", HeaderValue::from_static("warp"));
        let res = authn
            .authenticate(&h, &view)
            .await
            .expect("placeholder key proxy header");
        assert_eq!(res.principal_id, "jit-user");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // 3. Invalid real-shaped cclb_ key + valid proxy header -> fails closed without calling callback.
        h.insert(
            "x-api-key",
            HeaderValue::from_static("cclb_deadbeef_secret"),
        );
        let err = authn_error(authn.authenticate(&h, &view).await);
        assert_eq!(err, BuiltinAuthError::InvalidFormat);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // 4. Multiple distinct configured proxy headers simultaneously -> rejected as ambiguous.
        let two_view = principal_view(true).with_proxy_auth_headers(
            vec![
                http::HeaderName::from_static("cf-access-jwt-assertion"),
                http::HeaderName::from_static("x-goog-iap-jwt-assertion"),
            ],
            42,
        );
        let mut both = HeaderMap::new();
        both.insert(
            "cf-access-jwt-assertion",
            HeaderValue::from_static("edge.jwt.token"),
        );
        both.insert(
            "x-goog-iap-jwt-assertion",
            HeaderValue::from_static("iap.jwt.token"),
        );
        assert_eq!(
            authn_error(authn.authenticate(&both, &two_view).await),
            BuiltinAuthError::InvalidFormat
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // 5. Non-UTF-8 explicit auth header + valid proxy header -> fails closed with InvalidFormat.
        let mut bad_utf8 = HeaderMap::new();
        bad_utf8.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_bytes(b"Bearer \xff\xfe").unwrap(),
        );
        bad_utf8.insert(
            "cf-access-jwt-assertion",
            HeaderValue::from_static("edge.jwt.token"),
        );
        assert_eq!(
            authn_error(authn.authenticate(&bad_utf8, &view).await),
            BuiltinAuthError::InvalidFormat
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn unknown_kid_triggers_cooldown_bounded_reconcile_fallback() {
        use cc_lb_clock::Clock as _;
        use std::sync::atomic::{AtomicUsize, Ordering};

        tokio::time::pause();
        let now = unix_secs(cc_lb_clock::SystemClock.now());
        let target_id = uuid::Uuid::new_v4().to_string();
        let old_pair = cc_lb_oidc::FederatedSigningKeyPair::generate("kid-old".to_owned()).unwrap();
        let new_pair = cc_lb_oidc::FederatedSigningKeyPair::generate("kid-new".to_owned()).unwrap();
        let new_token = new_pair.sign(&federated_claims(&target_id, now)).unwrap();
        let random_kid_pair =
            cc_lb_oidc::FederatedSigningKeyPair::generate("kid-bogus".to_owned()).unwrap();
        let random_token = random_kid_pair
            .sign(&federated_claims(&target_id, now))
            .unwrap();

        let old_view = Arc::new(
            PrincipalView::for_tests(&target_id, true, Vec::new(), Vec::new(), HashMap::new())
                .with_federation_verifier(Arc::new(
                    cc_lb_oidc::FederatedTokenVerifier::with_keys(
                        "cc-lb",
                        HashMap::from([(
                            "kid-old".to_owned(),
                            Arc::new(old_pair.verifying_key()),
                        )]),
                    ),
                )),
        );
        let refreshed_view = Arc::new(
            PrincipalView::for_tests(&target_id, true, Vec::new(), Vec::new(), HashMap::new())
                .with_federation_verifier(Arc::new(
                    cc_lb_oidc::FederatedTokenVerifier::with_keys(
                        "cc-lb",
                        HashMap::from([
                            ("kid-old".to_owned(), Arc::new(old_pair.verifying_key())),
                            ("kid-new".to_owned(), Arc::new(new_pair.verifying_key())),
                        ]),
                    ),
                )),
        );

        let (authn, _) = api_key_authn(LookupAction::Unavailable);
        let reconcile_calls = Arc::new(AtomicUsize::new(0));
        let view_slot = Arc::new(std::sync::Mutex::new(Arc::clone(&old_view)));
        authn.set_principal_miss_fallback(
            Arc::new(StubPrincipalStore { record: None }),
            {
                let reconcile_calls = Arc::clone(&reconcile_calls);
                let view_slot = Arc::clone(&view_slot);
                let refreshed_view = Arc::clone(&refreshed_view);
                Arc::new(move || {
                    let reconcile_calls = Arc::clone(&reconcile_calls);
                    let view_slot = Arc::clone(&view_slot);
                    let refreshed_view = Arc::clone(&refreshed_view);
                    Box::pin(async move {
                        reconcile_calls.fetch_add(1, Ordering::SeqCst);
                        *view_slot.lock().unwrap() = refreshed_view;
                    })
                })
            },
            {
                let view_slot = Arc::clone(&view_slot);
                Arc::new(move || Arc::clone(&view_slot.lock().unwrap()))
            },
        );

        // 1. Unknown kid recovers via 1 bounded reconcile and authenticates against refreshed view.
        let ok = authn
            .authenticate(&headers(&new_token), &old_view)
            .await
            .expect("refreshed verifier should accept newly minted kid");
        assert_eq!(ok.principal_id, target_id);
        assert_eq!(reconcile_calls.load(Ordering::SeqCst), 1);

        // 2. Unknown kid flood within 5s cooldown rejects immediately without invoking reconcile.
        assert_eq!(
            authn_error(authn.authenticate(&headers(&random_token), &refreshed_view).await),
            BuiltinAuthError::SignatureMismatch
        );
        assert_eq!(reconcile_calls.load(Ordering::SeqCst), 1);

        // 3. Advancing past the 5s cooldown allows another bounded reconcile attempt.
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(
            authn_error(authn.authenticate(&headers(&random_token), &refreshed_view).await),
            BuiltinAuthError::SignatureMismatch
        );
        assert_eq!(reconcile_calls.load(Ordering::SeqCst), 2);
    }
}
