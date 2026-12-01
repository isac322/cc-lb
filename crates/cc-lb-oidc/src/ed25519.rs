use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwap;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{ED25519, Ed25519KeyPair, KeyPair as _, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::jws::{CompactJwt, JwsAlgorithm, JwsError};

pub const FEDERATED_JWT_TYP: &str = "at+jwt";
pub const FEDERATED_AUTH_KIND: &str = "federated";
const CLOCK_SKEW_LEEWAY_SECS: u64 = 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FederatedAccessClaims {
    pub iss: String,
    pub sub: String,
    pub jti: String,
    pub iat: u64,
    pub exp: u64,
    pub auth_kind: String,
    pub rule_id: String,
    pub authority: String,
    pub ext_sub: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FederatedTokenError {
    #[error("malformed federated token")]
    Malformed,
    #[error("unsupported federated token header")]
    UnsupportedHeader,
    #[error("unknown signing key id")]
    UnknownKid,
    #[error("federated token signature verification failed")]
    SignatureMismatch,
    #[error("federated token expired")]
    Expired,
    #[error("federated token is not yet valid")]
    NotYetValid,
    #[error("federated token issuer mismatch")]
    IssuerMismatch,
    #[error("federated token claims invalid")]
    InvalidClaims,
    #[error("failed to serialize or sign federated token")]
    SigningFailed,
}

impl From<JwsError> for FederatedTokenError {
    fn from(value: JwsError) -> Self {
        match value {
            JwsError::TokenTooLarge | JwsError::MalformedToken => Self::Malformed,
            JwsError::UnsupportedAlgorithm
            | JwsError::InvalidKid
            | JwsError::UnsupportedCriticalHeader => Self::UnsupportedHeader,
            JwsError::SignatureMismatch | JwsError::KeyAlgorithmMismatch => Self::SignatureMismatch,
        }
    }
}

pub struct FederatedSigningKeyPair {
    kid: String,
    pkcs8_bytes: Vec<u8>,
    key_pair: Ed25519KeyPair,
    public_key_b64: String,
}

impl Drop for FederatedSigningKeyPair {
    fn drop(&mut self) {
        self.pkcs8_bytes.zeroize();
    }
}

impl FederatedSigningKeyPair {
    pub fn generate(kid: String) -> Result<Self, FederatedTokenError> {
        let rng = SystemRandom::new();
        let pkcs8 =
            Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| FederatedTokenError::SigningFailed)?;
        Self::from_pkcs8_bytes(kid, pkcs8.as_ref().to_vec())
    }

    pub fn from_pkcs8_bytes(
        kid: String,
        pkcs8_bytes: Vec<u8>,
    ) -> Result<Self, FederatedTokenError> {
        if kid.is_empty() || kid.len() > crate::jws::MAX_KID_LEN {
            return Err(FederatedTokenError::UnsupportedHeader);
        }
        let key_pair = Ed25519KeyPair::from_pkcs8(&pkcs8_bytes)
            .map_err(|_| FederatedTokenError::SigningFailed)?;
        let public_key_b64 = URL_SAFE_NO_PAD.encode(key_pair.public_key().as_ref());
        Ok(Self {
            kid,
            pkcs8_bytes,
            key_pair,
            public_key_b64,
        })
    }

    pub fn kid(&self) -> &str {
        &self.kid
    }

    pub fn pkcs8_bytes(&self) -> &[u8] {
        &self.pkcs8_bytes
    }

    pub fn public_key_b64(&self) -> &str {
        &self.public_key_b64
    }

    pub fn verifying_key(&self) -> FederatedVerifyingKey {
        FederatedVerifyingKey::from_raw(self.kid.clone(), self.key_pair.public_key().as_ref())
    }

    pub fn sign(&self, claims: &FederatedAccessClaims) -> Result<String, FederatedTokenError> {
        let header_json = serde_json::json!({
            "alg": "EdDSA",
            "typ": FEDERATED_JWT_TYP,
            "kid": self.kid,
        });
        let header_bytes =
            serde_json::to_vec(&header_json).map_err(|_| FederatedTokenError::SigningFailed)?;
        let claims_bytes =
            serde_json::to_vec(claims).map_err(|_| FederatedTokenError::SigningFailed)?;
        let signing_input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(&header_bytes),
            URL_SAFE_NO_PAD.encode(&claims_bytes)
        );
        let signature = self.key_pair.sign(signing_input.as_bytes());
        Ok(format!(
            "{signing_input}.{}",
            URL_SAFE_NO_PAD.encode(signature.as_ref())
        ))
    }
}

#[derive(Clone)]
pub struct FederatedVerifyingKey {
    pub kid: String,
    public_key: Vec<u8>,
}

impl FederatedVerifyingKey {
    pub fn from_raw(kid: String, public_key: &[u8]) -> Self {
        Self {
            kid,
            public_key: public_key.to_vec(),
        }
    }

    pub fn from_b64(kid: String, public_key_b64: &str) -> Result<Self, FederatedTokenError> {
        let public_key = URL_SAFE_NO_PAD
            .decode(public_key_b64)
            .map_err(|_| FederatedTokenError::Malformed)?;
        if public_key.len() != 32 {
            return Err(FederatedTokenError::Malformed);
        }
        Ok(Self { kid, public_key })
    }

    pub fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), FederatedTokenError> {
        UnparsedPublicKey::new(&ED25519, &self.public_key)
            .verify(message, signature)
            .map_err(|_| FederatedTokenError::SignatureMismatch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedFederatedToken {
    pub kid: String,
    pub claims: FederatedAccessClaims,
}

pub struct FederatedTokenVerifier {
    expected_issuer: String,
    keys: Arc<ArcSwap<HashMap<String, Arc<FederatedVerifyingKey>>>>,
}

impl std::fmt::Debug for FederatedTokenVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FederatedTokenVerifier")
            .field("expected_issuer", &self.expected_issuer)
            .field("key_count", &self.keys.load().len())
            .finish()
    }
}

impl FederatedTokenVerifier {
    pub fn new(expected_issuer: impl Into<String>) -> Self {
        Self {
            expected_issuer: expected_issuer.into(),
            keys: Arc::new(ArcSwap::from_pointee(HashMap::new())),
        }
    }

    pub fn with_keys(
        expected_issuer: impl Into<String>,
        keys: HashMap<String, Arc<FederatedVerifyingKey>>,
    ) -> Self {
        Self {
            expected_issuer: expected_issuer.into(),
            keys: Arc::new(ArcSwap::from_pointee(keys)),
        }
    }

    pub fn replace_keys(&self, keys: HashMap<String, Arc<FederatedVerifyingKey>>) {
        self.keys.store(Arc::new(keys));
    }

    pub fn has_kid(&self, kid: &str) -> bool {
        self.keys.load().contains_key(kid)
    }

    pub fn verify(&self, token: &str) -> Result<VerifiedFederatedToken, FederatedTokenError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .map_err(|_| FederatedTokenError::InvalidClaims)?;
        self.verify_at(token, now)
    }

    pub fn verify_at(
        &self,
        token: &str,
        now_unix_secs: u64,
    ) -> Result<VerifiedFederatedToken, FederatedTokenError> {
        let jwt = CompactJwt::parse(token, crate::jws::MAX_COMPACT_JWT_BYTES)?;
        if jwt.alg != JwsAlgorithm::EdDsa {
            return Err(FederatedTokenError::UnsupportedHeader);
        }
        if jwt.header.typ.as_deref() != Some(FEDERATED_JWT_TYP) {
            return Err(FederatedTokenError::UnsupportedHeader);
        }

        let keys = self.keys.load();
        let key = keys
            .get(&jwt.header.key_id)
            .ok_or(FederatedTokenError::UnknownKid)?;
        key.verify(jwt.signing_input, &jwt.signature)?;

        let claims: FederatedAccessClaims =
            sonic_rs::from_slice(&jwt.claims_bytes).map_err(|_| FederatedTokenError::Malformed)?;
        if claims.iss != self.expected_issuer {
            return Err(FederatedTokenError::IssuerMismatch);
        }
        if claims.auth_kind != FEDERATED_AUTH_KIND
            || claims.sub.is_empty()
            || claims.jti.is_empty()
            || claims.rule_id.is_empty()
            || claims.authority.is_empty()
            || claims.ext_sub.is_empty()
        {
            return Err(FederatedTokenError::InvalidClaims);
        }
        if claims.exp <= now_unix_secs {
            return Err(FederatedTokenError::Expired);
        }
        if claims.iat > now_unix_secs.saturating_add(CLOCK_SKEW_LEEWAY_SECS) {
            return Err(FederatedTokenError::NotYetValid);
        }

        Ok(VerifiedFederatedToken {
            kid: jwt.header.key_id,
            claims,
        })
    }
}
