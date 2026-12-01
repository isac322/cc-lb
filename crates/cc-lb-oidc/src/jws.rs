use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::signature::{
    ECDSA_P256_SHA256_FIXED, ECDSA_P384_SHA384_FIXED, ED25519, RSA_PKCS1_2048_8192_SHA256,
    RSA_PSS_2048_8192_SHA256, RsaPublicKeyComponents, UnparsedPublicKey,
};
use serde::Deserialize;

pub const MAX_COMPACT_JWT_BYTES: usize = 16 * 1024;
pub const MAX_KID_LEN: usize = 256;
pub const MAX_JWKS_BODY_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JwsAlgorithm {
    Rs256,
    Ps256,
    Es256,
    Es384,
    EdDsa,
}

impl JwsAlgorithm {
    pub fn parse(raw: &str) -> Result<Self, JwsError> {
        match raw {
            "RS256" => Ok(Self::Rs256),
            "PS256" => Ok(Self::Ps256),
            "ES256" => Ok(Self::Es256),
            "ES384" => Ok(Self::Es384),
            "EdDSA" => Ok(Self::EdDsa),
            _ => Err(JwsError::UnsupportedAlgorithm),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rs256 => "RS256",
            Self::Ps256 => "PS256",
            Self::Es256 => "ES256",
            Self::Es384 => "ES384",
            Self::EdDsa => "EdDSA",
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum JwsError {
    #[error("JWT exceeds maximum length")]
    TokenTooLarge,
    #[error("malformed compact JWS")]
    MalformedToken,
    #[error("unsupported or disallowed JWS algorithm")]
    UnsupportedAlgorithm,
    #[error("invalid or missing JWT key id")]
    InvalidKid,
    #[error("signature verification failed")]
    SignatureMismatch,
    #[error("JWK does not match JWS algorithm")]
    KeyAlgorithmMismatch,
    #[error("unsupported critical JWT header")]
    UnsupportedCriticalHeader,
}

#[derive(Deserialize)]
pub struct JwtHeader {
    #[serde(rename = "alg")]
    pub algorithm: String,
    #[serde(rename = "kid", default)]
    pub key_id: String,
    #[serde(rename = "typ", default)]
    pub typ: Option<String>,
    /// Tracks whether a JSON `crit` header key was present (including explicit `null`).
    #[serde(
        rename = "crit",
        default,
        deserialize_with = "deserialize_present_field"
    )]
    pub crit: Option<Option<sonic_rs::Value>>,
}

fn deserialize_present_field<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

pub struct CompactJwt<'a> {
    pub header: JwtHeader,
    pub alg: JwsAlgorithm,
    pub claims_bytes: Vec<u8>,
    pub signing_input: &'a [u8],
    pub signature: Vec<u8>,
}

impl<'a> CompactJwt<'a> {
    pub fn parse(token: &'a str, max_bytes: usize) -> Result<Self, JwsError> {
        if token.len() > max_bytes {
            return Err(JwsError::TokenTooLarge);
        }
        let mut segments = token.split('.');
        let (Some(header_seg), Some(claims_seg), Some(sig_seg), None) = (
            segments.next(),
            segments.next(),
            segments.next(),
            segments.next(),
        ) else {
            return Err(JwsError::MalformedToken);
        };
        if header_seg.is_empty() || claims_seg.is_empty() || sig_seg.is_empty() {
            return Err(JwsError::MalformedToken);
        }

        let signing_input_len = header_seg.len() + 1 + claims_seg.len();
        let header_bytes = URL_SAFE_NO_PAD
            .decode(header_seg)
            .map_err(|_| JwsError::MalformedToken)?;
        let header: JwtHeader =
            sonic_rs::from_slice(&header_bytes).map_err(|_| JwsError::MalformedToken)?;
        if header.crit.is_some() {
            return Err(JwsError::UnsupportedCriticalHeader);
        }
        let alg = JwsAlgorithm::parse(&header.algorithm)?;
        if header.key_id.is_empty() || header.key_id.len() > MAX_KID_LEN {
            return Err(JwsError::InvalidKid);
        }

        let claims_bytes = URL_SAFE_NO_PAD
            .decode(claims_seg)
            .map_err(|_| JwsError::MalformedToken)?;
        let signature = URL_SAFE_NO_PAD
            .decode(sig_seg)
            .map_err(|_| JwsError::MalformedToken)?;

        Ok(Self {
            header,
            alg,
            claims_bytes,
            signing_input: &token.as_bytes()[..signing_input_len],
            signature,
        })
    }
}

#[derive(Clone, Debug)]
pub enum JwsKeyMaterial {
    Rsa { modulus: Vec<u8>, exponent: Vec<u8> },
    EcP256 { uncompressed_point: Vec<u8> },
    EcP384 { uncompressed_point: Vec<u8> },
    Ed25519 { public_key: Vec<u8> },
}

#[derive(Clone, Debug)]
pub struct JwsKey {
    pub kid: String,
    pub alg_constraint: Option<JwsAlgorithm>,
    pub material: JwsKeyMaterial,
}

impl JwsKey {
    pub fn from_jwk(jwk: &Jwk) -> Option<Self> {
        if jwk.kid.is_empty() || jwk.kid.len() > MAX_KID_LEN {
            return None;
        }
        if jwk
            .key_use
            .as_deref()
            .is_some_and(|key_use| key_use != "sig")
        {
            return None;
        }
        if let Some(ops) = &jwk.key_ops
            && !ops.iter().any(|op| op == "verify")
        {
            return None;
        }

        let alg_constraint = match jwk.algorithm.as_deref() {
            Some(raw_alg) => Some(JwsAlgorithm::parse(raw_alg).ok()?),
            None => None,
        };

        let material = match jwk.kty.as_str() {
            "RSA" => {
                if let Some(alg) = alg_constraint
                    && !matches!(alg, JwsAlgorithm::Rs256 | JwsAlgorithm::Ps256)
                {
                    return None;
                }
                let modulus = URL_SAFE_NO_PAD.decode(jwk.modulus.as_deref()?).ok()?;
                let exponent = URL_SAFE_NO_PAD.decode(jwk.exponent.as_deref()?).ok()?;
                if modulus.is_empty() || exponent.is_empty() {
                    return None;
                }
                JwsKeyMaterial::Rsa { modulus, exponent }
            }
            "EC" => {
                let crv = jwk.crv.as_deref()?;
                let x = URL_SAFE_NO_PAD.decode(jwk.x.as_deref()?).ok()?;
                let y = URL_SAFE_NO_PAD.decode(jwk.y.as_deref()?).ok()?;
                match crv {
                    "P-256" => {
                        if let Some(alg) = alg_constraint
                            && alg != JwsAlgorithm::Es256
                        {
                            return None;
                        }
                        if x.len() != 32 || y.len() != 32 {
                            return None;
                        }
                        let mut point = Vec::with_capacity(65);
                        point.push(0x04);
                        point.extend_from_slice(&x);
                        point.extend_from_slice(&y);
                        JwsKeyMaterial::EcP256 {
                            uncompressed_point: point,
                        }
                    }
                    "P-384" => {
                        if let Some(alg) = alg_constraint
                            && alg != JwsAlgorithm::Es384
                        {
                            return None;
                        }
                        if x.len() != 48 || y.len() != 48 {
                            return None;
                        }
                        let mut point = Vec::with_capacity(97);
                        point.push(0x04);
                        point.extend_from_slice(&x);
                        point.extend_from_slice(&y);
                        JwsKeyMaterial::EcP384 {
                            uncompressed_point: point,
                        }
                    }
                    _ => return None,
                }
            }
            "OKP" => {
                if jwk.crv.as_deref()? != "Ed25519" {
                    return None;
                }
                if let Some(alg) = alg_constraint
                    && alg != JwsAlgorithm::EdDsa
                {
                    return None;
                }
                let public_key = URL_SAFE_NO_PAD.decode(jwk.x.as_deref()?).ok()?;
                if public_key.len() != 32 {
                    return None;
                }
                JwsKeyMaterial::Ed25519 { public_key }
            }
            _ => return None,
        };

        Some(Self {
            kid: jwk.kid.clone(),
            alg_constraint,
            material,
        })
    }

    pub fn verify(
        &self,
        alg: JwsAlgorithm,
        message: &[u8],
        signature: &[u8],
    ) -> Result<(), JwsError> {
        if let Some(expected_alg) = self.alg_constraint
            && expected_alg != alg
        {
            return Err(JwsError::KeyAlgorithmMismatch);
        }

        let result = match (&self.material, alg) {
            (JwsKeyMaterial::Rsa { modulus, exponent }, JwsAlgorithm::Rs256) => {
                RsaPublicKeyComponents {
                    n: modulus,
                    e: exponent,
                }
                .verify(&RSA_PKCS1_2048_8192_SHA256, message, signature)
            }
            (JwsKeyMaterial::Rsa { modulus, exponent }, JwsAlgorithm::Ps256) => {
                RsaPublicKeyComponents {
                    n: modulus,
                    e: exponent,
                }
                .verify(&RSA_PSS_2048_8192_SHA256, message, signature)
            }
            (JwsKeyMaterial::EcP256 { uncompressed_point }, JwsAlgorithm::Es256) => {
                UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, uncompressed_point)
                    .verify(message, signature)
            }
            (JwsKeyMaterial::EcP384 { uncompressed_point }, JwsAlgorithm::Es384) => {
                UnparsedPublicKey::new(&ECDSA_P384_SHA384_FIXED, uncompressed_point)
                    .verify(message, signature)
            }
            (JwsKeyMaterial::Ed25519 { public_key }, JwsAlgorithm::EdDsa) => {
                UnparsedPublicKey::new(&ED25519, public_key).verify(message, signature)
            }
            _ => return Err(JwsError::KeyAlgorithmMismatch),
        };

        result.map_err(|_| JwsError::SignatureMismatch)
    }
}

#[derive(Deserialize)]
pub struct JwksDocument {
    pub keys: Vec<Jwk>,
}

#[derive(Deserialize)]
pub struct Jwk {
    #[serde(default)]
    pub kid: String,
    #[serde(default)]
    pub kty: String,
    #[serde(rename = "alg", default)]
    pub algorithm: Option<String>,
    #[serde(rename = "use", default)]
    pub key_use: Option<String>,
    #[serde(default)]
    pub key_ops: Option<Vec<String>>,
    #[serde(rename = "n", default)]
    pub modulus: Option<String>,
    #[serde(rename = "e", default)]
    pub exponent: Option<String>,
    #[serde(default)]
    pub crv: Option<String>,
    #[serde(default)]
    pub x: Option<String>,
    #[serde(default)]
    pub y: Option<String>,
}

/// Error returned when a raw JWKS document cannot be parsed or yields no usable keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidJwksError;

impl std::fmt::Display for InvalidJwksError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid JWKS document")
    }
}

impl std::error::Error for InvalidJwksError {}

pub fn parse_jwks_bytes(body: &[u8]) -> Result<HashMap<String, Arc<JwsKey>>, InvalidJwksError> {
    if body.len() > MAX_JWKS_BODY_BYTES {
        return Err(InvalidJwksError);
    }
    let document: JwksDocument = sonic_rs::from_slice(body).map_err(|_| InvalidJwksError)?;
    let mut keys = HashMap::with_capacity(document.keys.len());
    for jwk in document.keys {
        if let Some(parsed) = JwsKey::from_jwk(&jwk) {
            keys.insert(parsed.kid.clone(), Arc::new(parsed));
        }
    }
    Ok(keys)
}
