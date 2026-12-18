//! Admin authorization and transactional policy planning (ADR 0018).

pub(crate) mod catalog;
mod fingerprint;
pub(crate) mod http;
pub(crate) mod planner;
pub(crate) mod policy;
mod profile;
pub(crate) mod routes;
mod startup;

pub use catalog::CATALOG_EPOCH;
pub use fingerprint::{AdmissionProfile, AdmissionProfileError};
pub use profile::{AdmissionPreflight, AdmissionProfileReplacement, ProfileReplaceError};
pub use startup::{RbacStartupError, reconcile_startup};

#[cfg(test)]
mod tests;
