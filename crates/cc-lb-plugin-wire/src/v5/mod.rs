//! Provider-native pricing context wire schema version 5.
//!
//! V5 preserves the V4 filter layout while extending [`NativeCachePricingProvider`]
//! with [`NativeCachePricingProvider::Muse`] so filter plugins on `wire = 5`
//! distinguish Muse native cache pricing from `Unknown`.

use alloc::boxed::Box;

use rkyv::{Archive, Deserialize, Serialize, with::InlineAsBox};

pub use crate::v2::{
    CachePricingSummary, CachePricingSummaryRef, Claim, ClaimRef, FilterResponse, Header,
    HeaderRef, OptionalStrRef, PerCandidateReason, Principal, PrincipalRef,
    SubscriptionQuotaSample, SubscriptionQuotaSampleRef, Upstream, UpstreamCandidate,
    UpstreamCandidateRef, UpstreamIdentity, UpstreamIdentityRef, UpstreamRef,
};
pub use crate::v3::{
    NativeCachePricingComponent, NativeCachePricingLifetime, NativeCachePricingRate,
    NativeCachePricingRateRef, NativeCachePricingStatus,
};

/// Provider that owns native cache pricing semantics.
#[derive(Archive, Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[rkyv(derive(Debug))]
pub enum NativeCachePricingProvider {
    Unknown,
    Anthropic,
    OpenAi,
    Gemini,
    Xai,
    Muse,
}

/// Versioned provider-native pricing context carried by a V5 filter request.
#[derive(Archive, Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[rkyv(derive(Debug))]
pub struct NativeCachePricing {
    pub version: u8,
    pub provider: NativeCachePricingProvider,
    pub rates: Box<[NativeCachePricingRate]>,
}

#[derive(Archive, Serialize)]
pub struct NativeCachePricingRef<'a> {
    pub version: u8,
    pub provider: NativeCachePricingProvider,
    #[rkyv(with = InlineAsBox)]
    pub rates: &'a [NativeCachePricingRateRef],
}

/// Naming aliases used by pricing and plugin callers.
pub type NativePricingProvider = NativeCachePricingProvider;
pub type NativePricingStatus = NativeCachePricingStatus;
pub type NativePricingLifetime = NativeCachePricingLifetime;
pub type NativePricingRate = NativeCachePricingRate;
pub type NativePricingRateRef = NativeCachePricingRateRef;
pub type ProviderNativePricing = NativeCachePricing;
pub type ProviderNativePricingRef<'a> = NativeCachePricingRef<'a>;
pub type NativePricingContext = NativeCachePricing;

/// V5 filter input. `native_pricing` carries explicit provider semantics
/// including [`NativeCachePricingProvider::Muse`].
#[derive(Archive, Serialize, Deserialize, Clone, Debug)]
#[rkyv(derive(Debug))]
pub struct FilterRequest {
    pub request_id: Box<str>,
    /// Host time in Unix milliseconds, fixed for this filter pipeline decision.
    pub now_unix_millis: u64,
    pub thread_id: Option<Box<str>>,
    pub service_tier: Option<Box<str>>,
    pub canonical_model_id: Box<str>,
    pub cache_pricing: CachePricingSummary,
    pub native_pricing: NativeCachePricing,
    pub method: Box<str>,
    pub path: Box<str>,
    pub query: Option<Box<str>>,
    pub headers: Box<[Header]>,
    pub body: Box<[u8]>,
    pub principal: Principal,
    pub candidates: Box<[UpstreamCandidate]>,
}

#[derive(Archive, Serialize)]
pub struct FilterRequestRef<'a> {
    #[rkyv(with = InlineAsBox)]
    pub request_id: &'a str,
    /// Host time in Unix milliseconds, fixed for this filter pipeline decision.
    pub now_unix_millis: u64,
    pub thread_id: Option<OptionalStrRef<'a>>,
    pub service_tier: Option<OptionalStrRef<'a>>,
    #[rkyv(with = InlineAsBox)]
    pub canonical_model_id: &'a str,
    pub cache_pricing: CachePricingSummaryRef<'a>,
    pub native_pricing: NativeCachePricingRef<'a>,
    #[rkyv(with = InlineAsBox)]
    pub method: &'a str,
    #[rkyv(with = InlineAsBox)]
    pub path: &'a str,
    pub query: Option<OptionalStrRef<'a>>,
    #[rkyv(with = InlineAsBox)]
    pub headers: &'a [HeaderRef<'a>],
    #[rkyv(with = InlineAsBox)]
    pub body: &'a [u8],
    pub principal: PrincipalRef<'a>,
    #[rkyv(with = InlineAsBox)]
    pub candidates: &'a [UpstreamCandidateRef<'a>],
}

include!(concat!(env!("OUT_DIR"), "/wire_schema_v5_impls.rs"));
