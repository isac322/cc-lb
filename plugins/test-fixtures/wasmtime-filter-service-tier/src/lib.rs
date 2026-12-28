#![cfg_attr(target_arch = "wasm32", no_std)]

extern crate alloc;

use alloc::boxed::Box;

use cc_lb_pdk_wasmtime::types::v2::{FilterResponse, PerCandidateReason};
use cc_lb_pdk_wasmtime::types::v3::FilterRequest;
use cc_lb_pdk_wasmtime::types::v4::ArchivedFilterRequest;

#[cc_lb_pdk_wasmtime::plugin(
    name = "wasmtime-filter-service-tier",
    version = "0.1.0",
    description = "Test fixture for requested service tier and host decision time",
    usage = "Testing only"
)]
mod fixture {
    use super::*;

    #[cc_lb_pdk_wasmtime::handler(
        filter,
        provider = "anthropic",
        wire = 3,
        description = "Returns the requested service tier as its reason",
        usage = "Testing only"
    )]
    pub fn filter(request: FilterRequest) -> FilterResponse {
        assert_eq!(request.service_tier.as_deref(), Some("priority"));
        FilterResponse {
            results: Box::new([PerCandidateReason {
                upstream_id: Box::from("11111111-1111-1111-1111-111111111111"),
                decision: Box::from("reject"),
                reason: request.service_tier.unwrap_or_else(|| Box::from("none")),
            }]),
        }
    }

    #[cc_lb_pdk_wasmtime::handler(
        filter,
        provider = "gemini",
        wire = 4,
        description = "Rejects candidates at or after a configured Unix-millisecond deadline",
        usage = "Testing only",
        view
    )]
    pub fn time_gate(request: &ArchivedFilterRequest) -> FilterResponse {
        let deadline = request
            .principal
            .claims
            .iter()
            .find(|claim| &*claim.key == "deadline_unix_millis")
            .map(|claim| {
                core::str::from_utf8(&claim.value)
                    .expect("UTF-8 deadline")
                    .parse::<u64>()
                    .expect("Unix-millisecond deadline")
            });
        let expired =
            deadline.is_some_and(|deadline| request.now_unix_millis.to_native() >= deadline);
        let (decision, reason) = if expired {
            ("reject", "deadline reached")
        } else {
            ("accept", "")
        };
        FilterResponse {
            results: request
                .candidates
                .iter()
                .map(|candidate| PerCandidateReason {
                    upstream_id: Box::from(&*candidate.upstream_id),
                    decision: Box::from(decision),
                    reason: Box::from(reason),
                })
                .collect(),
        }
    }
}

pub use fixture::filter;
