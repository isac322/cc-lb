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

pub type PrincipalMissRebindCallback =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

#[derive(Clone)]
struct PrincipalMissFallback {
    store: Arc<dyn PrincipalStore>,
    on_miss: PrincipalMissRebindCallback,
}

#[derive(Clone)]
pub struct BuiltinAuthn {
    key_store: Arc<KeyStore>,
    clock: ClockHandle,
    principal_miss_fallback: Arc<OnceLock<PrincipalMissFallback>>,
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
    #[error("api key storage unavailable")]
    Unavailable,
}

impl BuiltinAuthError {
    pub fn http_status(&self) -> u16 {
        match self {
            Self::Unavailable => 503,
            Self::PrincipalDisabled => 403,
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
        }
    }

    /// Registers a bounded storage lookup + view-rebind hook used only when a
    /// cryptographically verified federated `at+jwt` references a principal ID
    /// not yet present in the caller's in-memory [`PrincipalView`] (e.g., cross-replica
    /// JIT provisioning before the `NOTIFY` / reconcile tick lands).
    pub fn set_principal_miss_fallback(
        &self,
        store: Arc<dyn PrincipalStore>,
        on_miss: PrincipalMissRebindCallback,
    ) {
        let _ = self
            .principal_miss_fallback
            .set(PrincipalMissFallback { store, on_miss });
    }

    pub async fn authenticate(
        &self,
        headers: &http::HeaderMap,
        view: &PrincipalView,
    ) -> Result<AuthnSuccess, BuiltinAuthError> {
        let input = extract_credential(headers)?;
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
        })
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
        let verified = verifier
            .verify_at(token, now)
            .map_err(map_federated_error)?;
        let principal_id = verified.claims.sub;
        let principal_kind = match verify_principal_active(view, &principal_id) {
            Ok(kind) => kind,
            Err(BuiltinAuthError::PrincipalMissing) => {
                if let Some(fallback) = self.principal_miss_fallback.get() {
                    let parsed_id = uuid::Uuid::parse_str(&principal_id)
                        .map_err(|_| BuiltinAuthError::PrincipalMissing)?;
                    let lookup = tokio::time::timeout(
                        Duration::from_secs(2),
                        fallback.store.get_by_id(parsed_id),
                    )
                    .await;
                    match lookup {
                        Ok(Ok(Some(rec))) => {
                            if !rec.enabled || rec.deleted_at_unix_secs.is_some() {
                                return Err(BuiltinAuthError::PrincipalDisabled);
                            }
                            (fallback.on_miss)().await;
                            rec.kind
                        }
                        Ok(Ok(None)) => return Err(BuiltinAuthError::PrincipalMissing),
                        Ok(Err(_)) | Err(_) => return Err(BuiltinAuthError::Unavailable),
                    }
                } else {
                    return Err(BuiltinAuthError::PrincipalMissing);
                }
            }
            Err(other) => return Err(other),
        };

        let synthetic_key_id = format!("fed:{principal_id}");
        let record = StoredApiKeyRecord {
            label: format!("federated:{}", verified.claims.rule_id),
            issued_at_unix_secs: verified.claims.iat,
            revoked_at_unix_secs: None,
            key_hash_b64: synthetic_key_id.clone(),
            verify_hash: [0u8; 32],
            secret_salt: [0u8; 16],
            limit_overrides: Vec::new(),
            status: KeyStatus::Active,
            expires_at_unix_secs: Some(verified.claims.exp),
            last_4: "jwt".to_owned(),
            description: None,
            index_hash: [0u8; 32],
        };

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
        })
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
            .map_err(|_| BuiltinAuthError::MissingHeader)?;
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
    let bearer = authorization.and_then(|value| {
        let (scheme, credential) = value.split_once(' ')?;
        scheme.eq_ignore_ascii_case("Bearer").then_some(credential)
    });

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
}
