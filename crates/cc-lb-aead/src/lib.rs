#![forbid(unsafe_code)]

//! AEAD service primitives for the multi-database backend.
//!
//! This crate provides the AEAD service boundary above storage so future
//! implementations can encrypt and decrypt opaque ciphertext without coupling
//! backends to crypto details.

pub mod encrypted_field;
pub mod error;
pub mod service;

pub use cc_lb_oauth_protocol::GeminiOAuthProfile;
pub use encrypted_field::{
    ACCESS_TOKEN_EXPIRY_SKEW_SECS, AeadEncryptedField, EncryptedOAuthTokens, MuseMintedKey,
    OAuthTokenBundle,
};
pub use error::{AeadError, AeadResult};
pub use service::AeadService;
