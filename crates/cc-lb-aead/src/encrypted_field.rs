use std::fmt;
use std::marker::PhantomData;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{AeadError, AeadResult};
use crate::service::AeadService;

/// A generic wrapper for AEAD-encrypted fields bound to AAD (Associated Authenticated Data).
///
/// `AeadEncryptedField<T>` stores an encrypted blob of a serializable value.
/// Encryption and decryption are bound to an Associated Authenticated Data (AAD)
/// value, typically a resource identifier. Decryption fails if the AAD does not match.
///
/// The wrapped plaintext type `T` must implement `Serialize` and `Deserialize`.
///
/// # Security
/// - Decryption fails if AAD does not match.
/// - Plaintext is never cached or exposed through Debug output.
/// - Ciphertext tampering is detected by authenticated encryption.
#[derive(Clone, PartialEq, Eq)]
pub struct AeadEncryptedField<T: Serialize + for<'de> Deserialize<'de>> {
    ciphertext: Vec<u8>,
    _phantom: PhantomData<T>,
}

impl<T: Serialize + for<'de> Deserialize<'de>> AeadEncryptedField<T> {
    /// Encrypt a value with AEAD and bind it to AAD.
    ///
    /// The plaintext is serialized to JSON, encrypted, and the nonce is prepended
    /// to the ciphertext. Decryption requires the same AAD.
    ///
    /// # Arguments
    ///
    /// * `aead` - The AEAD service instance.
    /// * `plaintext` - The value to encrypt.
    /// * `aad` - Associated Authenticated Data (e.g., resource ID). Non-empty recommended.
    ///
    /// # Returns
    ///
    /// A new `AeadEncryptedField` wrapping the ciphertext, or an error if
    /// serialization or encryption fails.
    pub fn encrypt(aead: &AeadService, plaintext: &T, aad: &[u8]) -> AeadResult<Self> {
        let json = serde_json::to_vec(plaintext).map_err(|_| AeadError::EncryptionFailed)?;
        let ciphertext = aead.encrypt(&json, aad)?;
        Ok(Self {
            ciphertext,
            _phantom: PhantomData,
        })
    }

    /// Decrypt the wrapped value using AEAD, authenticated against AAD.
    ///
    /// The decrypted bytes are deserialized from JSON.
    ///
    /// # Arguments
    ///
    /// * `aead` - The AEAD service instance.
    /// * `aad` - Associated Authenticated Data (must match encryption AAD).
    ///
    /// # Returns
    ///
    /// The decrypted value, or an error if decryption fails (wrong AAD, tampered data)
    /// or deserialization fails.
    pub fn decrypt(&self, aead: &AeadService, aad: &[u8]) -> AeadResult<T> {
        let json = aead.decrypt(&self.ciphertext, aad)?;
        serde_json::from_slice(&json).map_err(|_| AeadError::DecryptionFailed)
    }

    /// Access the raw ciphertext for external storage/serialization.
    ///
    pub fn ciphertext(&self) -> &[u8] {
        &self.ciphertext
    }

    pub fn from_ciphertext(ciphertext: Vec<u8>) -> Self {
        Self {
            ciphertext,
            _phantom: PhantomData,
        }
    }
}

impl<T: Serialize + for<'de> Deserialize<'de>> fmt::Debug for AeadEncryptedField<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let type_name = std::any::type_name::<T>().split("::").last().unwrap_or("T");
        write!(
            f,
            "AeadEncryptedField<{}({} bytes)>",
            type_name,
            self.ciphertext.len()
        )
    }
}

// Serde: serialize as base64 string (JSON-friendly and human-readable)
impl<T: Serialize + for<'de> Deserialize<'de>> Serialize for AeadEncryptedField<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let encoded = STANDARD.encode(&self.ciphertext);
        serializer.serialize_str(&encoded)
    }
}

// Serde: deserialize from base64 string
impl<'de, T: Serialize + for<'d> Deserialize<'d>> Deserialize<'de> for AeadEncryptedField<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let encoded = String::deserialize(deserializer)?;
        let ciphertext = STANDARD
            .decode(&encoded)
            .map_err(serde::de::Error::custom)?;
        Ok(Self {
            ciphertext,
            _phantom: PhantomData,
        })
    }
}

/// OAuth token bundle: the plaintext shape encrypted into `EncryptedOAuthTokens`.
///
/// This struct represents the upstream credentials for OAuth-based authentication.
/// It is the plaintext type that gets encrypted by `AeadEncryptedField`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OAuthTokenBundle {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_unix_secs: u64,
    /// When the token endpoint answered with this access token, on the clock
    /// that computed `expires_at_unix_secs`. `None` for imported logins and
    /// those stored by older versions: their token lifetime is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issued_at_unix_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token_expires_at_unix_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// OAuth client that issued this Google grant. Legacy bundles are Gemini CLI.
    #[serde(default)]
    pub oauth_profile: cc_lb_oauth_protocol::GeminiOAuthProfile,
    pub scopes: Vec<String>,
    /// `true` for long-lived (365-day) Anthropic credentials that must never be
    /// refreshed. Rotating such a grant makes Anthropic revoke the 365-day
    /// access token and hand back a short-lived one instead.
    #[serde(default)]
    pub never_refresh: bool,
    /// Inference key of a Muse Code login. `access_token` then only
    /// authenticates the exchange that renews this key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub muse: Option<MuseMintedKey>,
}

/// API key returned by the Muse Code key exchange.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MuseMintedKey {
    pub api_key: String,
    pub minted_at_unix_secs: i64,
    pub api_origin: String,
}

impl fmt::Debug for MuseMintedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MuseMintedKey")
            .field("api_key", &"[REDACTED]")
            .field("minted_at_unix_secs", &self.minted_at_unix_secs)
            .field("api_origin", &self.api_origin)
            .finish()
    }
}

/// An access token is refreshed at most this long before it expires.
const REFRESH_BEFORE_EXPIRY_SECS: u64 = 300;

/// Work outside a client request wants this much time left on an access token.
const REFRESH_BEFORE_USE_SECS: u64 = 60;

/// Requests no longer use an access token this close to its expiry.
pub const ACCESS_TOKEN_EXPIRY_SKEW_SECS: u64 = 30;

impl OAuthTokenBundle {
    /// Stored when the provider reports no token lifetime. It fits every signed
    /// 64-bit column and compares as unexpired.
    pub const EXPIRY_UNKNOWN: u64 = i64::MAX as u64;

    /// Builds a Muse Code bundle. Meta reports no token lifetime and offers no
    /// refresh grant, so the bundle is excluded from token refresh.
    pub fn for_muse(
        access_token: String,
        refresh_token: Option<String>,
        account_id: Option<String>,
        key: MuseMintedKey,
    ) -> Self {
        Self {
            access_token,
            refresh_token: refresh_token.unwrap_or_default(),
            expires_at_unix_secs: Self::EXPIRY_UNKNOWN,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            account_id,
            project_id: None,
            oauth_profile: cc_lb_oauth_protocol::GeminiOAuthProfile::default(),
            scopes: Vec::new(),
            never_refresh: true,
            muse: Some(key),
        }
    }

    pub fn known_expires_at_unix_secs(&self) -> Option<u64> {
        (self.expires_at_unix_secs != Self::EXPIRY_UNKNOWN).then_some(self.expires_at_unix_secs)
    }

    /// When to refresh the access token: five minutes before it expires, or
    /// half its lifetime before if that is less, but never sooner than
    /// [`ACCESS_TOKEN_EXPIRY_SKEW_SECS`] after the last exchange. Otherwise each
    /// refresh of a short-lived token would make the next one due.
    pub fn refresh_due_at_unix_secs(&self) -> u64 {
        let Some(issued_at) = self.issued_at_unix_secs else {
            return self
                .expires_at_unix_secs
                .saturating_sub(REFRESH_BEFORE_EXPIRY_SECS);
        };
        let lifetime = self.expires_at_unix_secs.saturating_sub(issued_at);
        self.expires_at_unix_secs
            .saturating_sub(REFRESH_BEFORE_EXPIRY_SECS.min(lifetime / 2))
            .max(issued_at.saturating_add(ACCESS_TOKEN_EXPIRY_SKEW_SECS))
    }

    /// Whether work outside a client request, such as a usage poll, should
    /// refresh the access token first. A usable token whose refresh is not due
    /// is as fresh as the provider makes them.
    pub fn needs_refresh_before_use(&self, now_unix_secs: u64) -> bool {
        self.expires_at_unix_secs <= now_unix_secs.saturating_add(REFRESH_BEFORE_USE_SECS)
            && (now_unix_secs >= self.refresh_due_at_unix_secs() || !self.is_usable(now_unix_secs))
    }

    /// Whether the last exchange gave a token too short-lived to ever sign a
    /// request, and the next one is not due. The caller must fail: one exchange
    /// per caller would flood the provider and help nobody.
    pub fn refresh_must_wait(&self, now_unix_secs: u64) -> bool {
        self.issued_at_unix_secs.is_some_and(|issued_at| {
            !self.is_usable(issued_at) && now_unix_secs < self.refresh_due_at_unix_secs()
        })
    }

    fn is_usable(&self, now_unix_secs: u64) -> bool {
        self.expires_at_unix_secs > now_unix_secs.saturating_add(ACCESS_TOKEN_EXPIRY_SKEW_SECS)
    }

    /// The secret that signs inference requests.
    pub fn inference_secret(&self) -> &str {
        self.muse
            .as_ref()
            .map_or(self.access_token.as_str(), |key| key.api_key.as_str())
    }
}

/// Type alias for encrypted OAuth tokens.
pub type EncryptedOAuthTokens = AeadEncryptedField<OAuthTokenBundle>;

#[cfg(test)]
mod tests {
    use super::*;

    fn test_service() -> AeadService {
        AeadService::from_master_key([42; 32])
    }

    fn bundle_with_lifetime(issued_at: Option<u64>, expires_at: u64) -> OAuthTokenBundle {
        OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "access".to_owned(),
            refresh_token: "refresh".to_owned(),
            expires_at_unix_secs: expires_at,
            issued_at_unix_secs: issued_at,
            refresh_token_expires_at_unix_secs: None,
            scopes: Vec::new(),
            account_id: None,
            project_id: None,
            never_refresh: false,
            muse: None,
        }
    }

    #[test]
    fn refresh_leaves_time_before_the_next_one_for_every_lifetime() {
        const ISSUED: u64 = 1_700_000_000;
        let mut last_due_after = 0;
        for lifetime in 0..=28_800 {
            let bundle = bundle_with_lifetime(Some(ISSUED), ISSUED + lifetime);
            let due_after = bundle.refresh_due_at_unix_secs() - ISSUED;
            assert!(due_after >= 30, "lifetime {lifetime}");
            assert!(due_after >= last_due_after, "lifetime {lifetime}");
            last_due_after = due_after;
            match lifetime {
                0..=60 => assert_eq!(due_after, 30, "lifetime {lifetime}"),
                61..600 => assert_eq!(due_after, lifetime.div_ceil(2), "lifetime {lifetime}"),
                _ => assert_eq!(due_after, lifetime - 300, "lifetime {lifetime}"),
            }
            // A clock that is far behind the one that stored the token.
            assert_eq!(
                bundle.refresh_must_wait(0),
                lifetime <= 30,
                "lifetime {lifetime}"
            );
            for now in [0, 1, 14, 15, 29, 30, 59, 60, due_after, lifetime] {
                let usable = now + 30 < lifetime;
                let due = now >= due_after;
                assert_eq!(
                    bundle.refresh_must_wait(ISSUED + now),
                    !due && lifetime <= 30,
                    "lifetime {lifetime}, {now} s after the exchange"
                );
                assert_eq!(
                    bundle.needs_refresh_before_use(ISSUED + now),
                    lifetime <= now + 60 && (due || !usable),
                    "lifetime {lifetime}, {now} s after the exchange"
                );
            }
        }
        let endless = bundle_with_lifetime(Some(ISSUED), u64::MAX);
        assert_eq!(endless.refresh_due_at_unix_secs(), u64::MAX - 300);
    }

    #[test]
    fn imported_token_is_refreshed_five_minutes_before_expiry() {
        // The lifetime is unknown, and an expired import must not wait.
        for expires_at in [0, 1, 300, 1_700_000_000] {
            let bundle = bundle_with_lifetime(None, expires_at);
            assert_eq!(
                bundle.refresh_due_at_unix_secs(),
                expires_at.saturating_sub(300)
            );
            assert!(!bundle.refresh_must_wait(expires_at));
            assert!(bundle.needs_refresh_before_use(expires_at.saturating_sub(60)));
            if expires_at > 60 {
                assert!(!bundle.needs_refresh_before_use(expires_at - 61));
            }
        }
    }

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let aead = test_service();
        let original = OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "sk-test-access".to_string(),
            refresh_token: "sk-test-refresh".to_string(),
            expires_at_unix_secs: 1234567890,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: vec!["scope1".to_string(), "scope2".to_string()],
            account_id: None,
            project_id: None,
            never_refresh: false,
            muse: None,
        };
        let aad = b"upstream-id-001";

        let encrypted =
            AeadEncryptedField::encrypt(&aead, &original, aad).expect("encrypt succeeds");
        let decrypted = encrypted.decrypt(&aead, aad).expect("decrypt succeeds");

        assert_eq!(decrypted.access_token, original.access_token);
        assert_eq!(decrypted.refresh_token, original.refresh_token);
        assert_eq!(
            decrypted.expires_at_unix_secs,
            original.expires_at_unix_secs
        );
        assert_eq!(decrypted.scopes, original.scopes);
    }

    #[test]
    fn wrong_aad_fails_decrypt() {
        let aead = test_service();
        let bundle = OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "sk-test".to_string(),
            refresh_token: "sk-test-refresh".to_string(),
            expires_at_unix_secs: 1234567890,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: vec![],
            account_id: None,
            project_id: None,
            never_refresh: false,
            muse: None,
        };

        let encrypted = AeadEncryptedField::encrypt(&aead, &bundle, b"upstream-001")
            .expect("encrypt with AAD=upstream-001");

        let result = encrypted.decrypt(&aead, b"upstream-002");
        assert!(matches!(result, Err(AeadError::DecryptionFailed)));
    }

    #[test]
    fn tampered_ciphertext_fails() {
        let aead = test_service();
        let bundle = OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "sk-test".to_string(),
            refresh_token: "sk-test-refresh".to_string(),
            expires_at_unix_secs: 1234567890,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: vec![],
            account_id: None,
            project_id: None,
            never_refresh: false,
            muse: None,
        };
        let aad = b"upstream-001";

        let mut encrypted = AeadEncryptedField::encrypt(&aead, &bundle, aad).expect("encrypt");

        // Tamper with last byte of ciphertext
        if let Some(last) = encrypted.ciphertext.last_mut() {
            *last ^= 0x01;
        }

        let result = encrypted.decrypt(&aead, aad);
        assert!(matches!(result, Err(AeadError::DecryptionFailed)));
    }

    #[test]
    fn serde_base64_roundtrip() {
        let aead = test_service();
        let bundle = OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "sk-test".to_string(),
            refresh_token: "sk-test-refresh".to_string(),
            expires_at_unix_secs: 1234567890,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: vec!["scope1".to_string()],
            account_id: None,
            project_id: None,
            never_refresh: false,
            muse: None,
        };
        let aad = b"upstream-001";

        let encrypted = AeadEncryptedField::encrypt(&aead, &bundle, aad).expect("encrypt");

        // Serialize to JSON (uses base64)
        let json = serde_json::to_string(&encrypted).expect("serialize to json");
        assert!(json.contains('"')); // JSON string quotes
        // Base64 is human-readable within the JSON
        assert!(json.is_ascii());

        // Deserialize back
        let decrypted_field: AeadEncryptedField<OAuthTokenBundle> =
            serde_json::from_str(&json).expect("deserialize from json");

        let decrypted = decrypted_field
            .decrypt(&aead, aad)
            .expect("decrypt after serde roundtrip");

        assert_eq!(decrypted.access_token, bundle.access_token);
        assert_eq!(decrypted.refresh_token, bundle.refresh_token);
    }

    #[test]
    fn serde_bytes_roundtrip() {
        let aead = test_service();
        let bundle = OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "sk-test".to_string(),
            refresh_token: "sk-test-refresh".to_string(),
            expires_at_unix_secs: 1234567890,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: vec!["scope1".to_string()],
            account_id: None,
            project_id: None,
            never_refresh: false,
            muse: None,
        };
        let aad = b"upstream-001";

        let encrypted = AeadEncryptedField::encrypt(&aead, &bundle, aad).expect("encrypt");

        let raw_bytes = encrypted.ciphertext().to_vec();

        let reconstructed = AeadEncryptedField::<OAuthTokenBundle>::from_ciphertext(raw_bytes);

        let decrypted = reconstructed
            .decrypt(&aead, aad)
            .expect("decrypt after bytes roundtrip");

        assert_eq!(decrypted.access_token, bundle.access_token);
        assert_eq!(decrypted.refresh_token, bundle.refresh_token);
    }

    #[test]
    fn debug_does_not_expose_plaintext() {
        let aead = test_service();
        let bundle = OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "sk-secret-token-that-must-not-appear".to_string(),
            refresh_token: "sk-refresh-secret".to_string(),
            expires_at_unix_secs: 1234567890,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: vec![],
            account_id: None,
            project_id: None,
            never_refresh: false,
            muse: None,
        };
        let aad = b"upstream-001";

        let encrypted = AeadEncryptedField::encrypt(&aead, &bundle, aad).expect("encrypt");

        let debug_output = format!("{:?}", encrypted);
        assert!(debug_output.contains("AeadEncryptedField"));
        assert!(debug_output.contains("bytes"));
        assert!(!debug_output.contains("sk-secret"));
        assert!(!debug_output.contains("sk-refresh"));
        assert!(!debug_output.contains(&bundle.access_token));
        assert!(!debug_output.contains(&bundle.refresh_token));
    }

    /// Credentials written before the long-lived OAuth mode existed have no
    /// `never_refresh` key in their encrypted JSON. `decrypt` maps any
    /// deserialization error to `DecryptionFailed`, so a non-defaulted field
    /// added to this struct would silently report every stored credential in
    /// every existing deployment as corrupted. Pin the on-disk compatibility.
    #[test]
    fn legacy_ciphertext_without_never_refresh_decrypts_as_refreshing() {
        let aead = test_service();
        let aad = b"upstream-001";

        // Byte-for-byte the plaintext shape cc-lb wrote before this field existed.
        let legacy = br#"{"access_token":"sk-old-access","refresh_token":"sk-old-refresh","expires_at_unix_secs":1234567890,"scopes":["user:inference"]}"#;
        let stored = AeadEncryptedField::<OAuthTokenBundle>::from_ciphertext(
            aead.encrypt(legacy, aad).expect("encrypt legacy plaintext"),
        );

        let bundle = stored
            .decrypt(&aead, aad)
            .expect("legacy ciphertext decrypts");

        assert_eq!(bundle.access_token, "sk-old-access");
        assert_eq!(bundle.refresh_token, "sk-old-refresh");
        assert_eq!(bundle.expires_at_unix_secs, 1234567890);
        assert_eq!(bundle.issued_at_unix_secs, None);
        assert_eq!(bundle.refresh_due_at_unix_secs(), 1234567890 - 300);
        assert_eq!(bundle.scopes, vec!["user:inference".to_string()]);
        assert!(
            !bundle.never_refresh,
            "an upgraded deployment must keep refreshing its existing credentials"
        );
    }

    #[test]
    fn muse_key_roundtrips_and_bundles_without_it_still_decrypt() {
        let aead = test_service();
        let aad = b"upstream-muse";
        let bundle = OAuthTokenBundle::for_muse(
            "oauth-test".to_owned(),
            None,
            Some("alice@example.com".to_owned()),
            MuseMintedKey {
                api_key: "LLM_1_test".to_owned(),
                minted_at_unix_secs: 7,
                api_origin: "https://api.meta.ai/".to_owned(),
            },
        );
        let decrypted = AeadEncryptedField::encrypt(&aead, &bundle, aad)
            .expect("encrypt")
            .decrypt(&aead, aad)
            .expect("decrypt");
        assert_eq!(decrypted, bundle);
        assert_eq!(decrypted.inference_secret(), "LLM_1_test");
        assert_eq!(decrypted.known_expires_at_unix_secs(), None);
        assert!(!format!("{:?}", decrypted.muse).contains("LLM_1_test"));

        let legacy =
            br#"{"access_token":"a","refresh_token":"r","expires_at_unix_secs":9,"scopes":[]}"#;
        let old = AeadEncryptedField::<OAuthTokenBundle>::from_ciphertext(
            aead.encrypt(legacy, aad).expect("encrypt legacy plaintext"),
        )
        .decrypt(&aead, aad)
        .expect("a bundle written before the field existed decrypts");
        assert_eq!(old.muse, None);
        assert_eq!(old.inference_secret(), "a");
        assert_eq!(old.known_expires_at_unix_secs(), Some(9));
        // Other providers' bundles keep the shape older replicas wrote.
        assert!(!serde_json::to_string(&old).expect("json").contains("muse"));
    }

    /// The other legacy shape: written after refresh-token expiry tracking landed
    /// but before the long-lived mode.
    #[test]
    fn legacy_ciphertext_with_refresh_expiry_decrypts_as_refreshing() {
        let aead = test_service();
        let aad = b"upstream-001";

        let legacy = br#"{"access_token":"a","refresh_token":"r","expires_at_unix_secs":1,"refresh_token_expires_at_unix_secs":99,"scopes":[]}"#;
        let stored = AeadEncryptedField::<OAuthTokenBundle>::from_ciphertext(
            aead.encrypt(legacy, aad).expect("encrypt legacy plaintext"),
        );

        let bundle = stored
            .decrypt(&aead, aad)
            .expect("legacy ciphertext decrypts");

        assert_eq!(bundle.refresh_token_expires_at_unix_secs, Some(99));
        assert!(!bundle.never_refresh);
    }
    #[test]
    fn oauth_account_id_roundtrips_and_legacy_ciphertext_defaults_to_none() {
        let aead = test_service();
        let aad = b"upstream-account-id";
        let bundle = OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "access-token".to_owned(),
            refresh_token: "refresh-token".to_owned(),
            expires_at_unix_secs: 1234567890,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: vec!["openid".to_owned()],
            never_refresh: false,
            account_id: Some("account-123".to_owned()),
            project_id: None,
            muse: None,
        };

        let encrypted = AeadEncryptedField::encrypt(&aead, &bundle, aad).expect("encrypt");
        let decrypted = encrypted.decrypt(&aead, aad).expect("decrypt");
        assert_eq!(decrypted.account_id.as_deref(), Some("account-123"));

        let legacy = br#"{"access_token":"legacy-access","refresh_token":"legacy-refresh","expires_at_unix_secs":1234567890,"scopes":["openid"]}"#;
        let stored = AeadEncryptedField::<OAuthTokenBundle>::from_ciphertext(
            aead.encrypt(legacy, aad).expect("encrypt legacy plaintext"),
        );
        let legacy_bundle = stored
            .decrypt(&aead, aad)
            .expect("decrypt legacy ciphertext");
        assert_eq!(legacy_bundle.account_id, None);
    }
    #[test]
    fn oauth_project_id_roundtrips_and_legacy_ciphertext_defaults_to_none() {
        let aead = test_service();
        let aad = b"upstream-project-id";
        let bundle = OAuthTokenBundle {
            oauth_profile: Default::default(),
            access_token: "access-token".to_owned(),
            refresh_token: "refresh-token".to_owned(),
            expires_at_unix_secs: 1234567890,
            issued_at_unix_secs: None,
            refresh_token_expires_at_unix_secs: None,
            scopes: vec!["openid".to_owned()],
            never_refresh: false,
            account_id: None,
            project_id: Some("gemini-project".to_owned()),
            muse: None,
        };

        let encrypted = AeadEncryptedField::encrypt(&aead, &bundle, aad).expect("encrypt");
        let decrypted = encrypted.decrypt(&aead, aad).expect("decrypt");
        assert_eq!(decrypted.project_id.as_deref(), Some("gemini-project"));

        let legacy = br#"{"access_token":"legacy-access","refresh_token":"legacy-refresh","expires_at_unix_secs":1234567890,"scopes":["openid"]}"#;
        let stored = AeadEncryptedField::<OAuthTokenBundle>::from_ciphertext(
            aead.encrypt(legacy, aad).expect("encrypt legacy plaintext"),
        );
        let legacy_bundle = stored
            .decrypt(&aead, aad)
            .expect("decrypt legacy ciphertext");
        assert_eq!(legacy_bundle.project_id, None);
    }
}
