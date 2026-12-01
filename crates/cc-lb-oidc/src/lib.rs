#![forbid(unsafe_code)]

//! Shared OIDC / JWS / JWKS verification and Ed25519 federated access token
//! minting & verification for `cc-lb`.
//!
//! Hot-path crates (such as `cc-lb-control` / `cc-lb-engine`) can depend on
//! this crate with `default-features = false` to get `FederatedTokenVerifier`
//! and JWS parsing without pulling `reqwest` or TLS client dependencies.

pub mod ed25519;
pub mod jws;

#[cfg(feature = "fetch")]
pub mod jwks;
#[cfg(feature = "fetch")]
pub mod verifier;

pub use ed25519::{
    FEDERATED_AUTH_KIND, FEDERATED_JWT_TYP, FederatedAccessClaims, FederatedSigningKeyPair,
    FederatedTokenError, FederatedTokenVerifier, FederatedVerifyingKey, VerifiedFederatedToken,
};
pub use jws::{
    CompactJwt, InvalidJwksError, Jwk, JwksDocument, JwsAlgorithm, JwsError, JwsKey, JwtHeader,
    MAX_COMPACT_JWT_BYTES, MAX_JWKS_BODY_BYTES, MAX_KID_LEN, parse_jwks_bytes,
};

#[cfg(feature = "fetch")]
pub use jwks::{JwksCache, JwksError, JwksFetchPolicy, JwksSource, validate_oidc_url};
#[cfg(feature = "fetch")]
pub use verifier::{
    Audience, OidcVerificationConfig, OidcVerificationError, OidcVerifier, VerifiedOidcClaims,
};
