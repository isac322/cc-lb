use cc_lb_pdk_wasmtime::__private::{DEFAULT_ALIGN, alloc_bytes, free_bytes};
use cc_lb_pdk_wasmtime::types::v2::{CachePricingSummary, FilterResponse, Principal};
use cc_lb_pdk_wasmtime::types::v3::{
    FilterRequest, NativeCachePricing, NativeCachePricingProvider,
};
use cc_lb_pdk_wasmtime::types::v4::{
    ArchivedNativeCachePricingProvider as ArchivedNativeCachePricingProviderV4,
    FilterRequest as FilterRequestV4, NativeCachePricing as NativeCachePricingV4,
    NativeCachePricingProvider as NativeCachePricingProviderV4,
};
use cc_lb_pdk_wasmtime::types::v5;
use rkyv::rancor::Error as RkyvError;

fn request() -> FilterRequest {
    FilterRequest {
        request_id: Box::from("req-pdk-service-tier"),
        thread_id: None,
        service_tier: Some(Box::from("priority")),
        canonical_model_id: Box::from("claude-test"),
        cache_pricing: CachePricingSummary {
            status: Box::from("known"),
            input_micros_per_million: None,
            cache_creation_5m_micros_per_million: None,
            cache_creation_1h_micros_per_million: None,
            cache_read_micros_per_million: None,
        },
        native_pricing: NativeCachePricing {
            version: 1,
            provider: NativeCachePricingProvider::Anthropic,
            rates: Box::new([]),
        },
        method: Box::from("POST"),
        path: Box::from("/v1/messages"),
        query: None,
        headers: Box::new([]),
        body: Box::from(&b"{}"[..]),
        principal: Principal {
            id: Box::from("tenant"),
            kind: Box::from("api_key"),
            claims: Box::new([]),
        },
        candidates: Box::new([]),
    }
}

fn copy_to_guest<T>(request: &T) -> (u32, u32)
where
    T: for<'a> rkyv::Serialize<
            rkyv::api::high::HighSerializer<
                rkyv::util::AlignedVec,
                rkyv::ser::allocator::ArenaHandle<'a>,
                RkyvError,
            >,
        >,
{
    let bytes = rkyv::to_bytes::<RkyvError>(request).expect("encode input");
    let len = u32::try_from(bytes.len()).expect("fixture fits u32");
    let ptr = alloc_bytes(len, DEFAULT_ALIGN);
    assert_ne!(ptr, 0);
    // SAFETY: alloc_bytes returned a live allocation of exactly len bytes,
    // and bytes.len() equals len, so this non-overlapping copy stays in bounds.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
    }
    (ptr, len)
}

fn free_response(packed: u64) {
    let (out_ptr, out_len) = cc_lb_pdk_wasmtime::types::unpack_ret(packed);
    assert_ne!(out_ptr, 0);
    assert_ne!(out_len, 0);
    free_bytes(out_ptr, out_len, DEFAULT_ALIGN);
}

#[test]
fn run_filter_dispatches_owned_service_tier() {
    let (ptr, len) = copy_to_guest(&request());
    let packed = cc_lb_pdk_wasmtime::__private::run_filter_v3(ptr, len, |request| {
        assert_eq!(request.service_tier.as_deref(), Some("priority"));
        FilterResponse {
            results: Box::new([]),
        }
    });

    free_response(packed);
}

#[test]
fn run_filter_dispatches_archived_service_tier() {
    let (ptr, len) = copy_to_guest(&request());
    let packed = cc_lb_pdk_wasmtime::__private::run_filter_v3_view(ptr, len, |request| {
        let tier: Option<&str> = request.service_tier.as_ref().map(|value| &**value);
        assert_eq!(tier, Some("priority"));
        FilterResponse {
            results: Box::new([]),
        }
    });

    free_response(packed);
}

fn request_v4_xai() -> FilterRequestV4 {
    FilterRequestV4 {
        request_id: Box::from("req-pdk-v4-xai"),
        now_unix_millis: 1_700_000_000_123,
        thread_id: None,
        service_tier: Some(Box::from("priority")),
        canonical_model_id: Box::from("grok-4"),
        cache_pricing: CachePricingSummary {
            status: Box::from("known"),
            input_micros_per_million: Some(2_000_000),
            cache_creation_5m_micros_per_million: None,
            cache_creation_1h_micros_per_million: None,
            cache_read_micros_per_million: Some(500_000),
        },
        native_pricing: NativeCachePricingV4 {
            version: 1,
            provider: NativeCachePricingProviderV4::Xai,
            rates: Box::new([]),
        },
        method: Box::from("POST"),
        path: Box::from("/v1/responses"),
        query: None,
        headers: Box::new([]),
        body: Box::from(&b"{}"[..]),
        principal: Principal {
            id: Box::from("tenant"),
            kind: Box::from("api_key"),
            claims: Box::new([]),
        },
        candidates: Box::new([]),
    }
}

fn request_v5_muse() -> v5::FilterRequest {
    let base = request_v4_xai();
    v5::FilterRequest {
        request_id: Box::from("req-pdk-v5-muse"),
        now_unix_millis: base.now_unix_millis,
        thread_id: base.thread_id,
        service_tier: base.service_tier,
        canonical_model_id: Box::from("muse-spark-1.3"),
        cache_pricing: base.cache_pricing,
        native_pricing: v5::NativeCachePricing {
            version: 1,
            provider: v5::NativeCachePricingProvider::Muse,
            rates: base.native_pricing.rates,
        },
        method: base.method,
        path: base.path,
        query: base.query,
        headers: base.headers,
        body: base.body,
        principal: base.principal,
        candidates: base.candidates,
    }
}

#[test]
fn run_filter_v5_dispatches_owned_muse_pricing_provider() {
    let (ptr, len) = copy_to_guest(&request_v5_muse());
    let packed = cc_lb_pdk_wasmtime::__private::run_filter_v5(ptr, len, |request| {
        assert_eq!(
            request.native_pricing.provider,
            v5::NativeCachePricingProvider::Muse
        );
        FilterResponse {
            results: Box::new([]),
        }
    });

    free_response(packed);
}

#[test]
fn run_filter_v5_dispatches_archived_muse_pricing_provider() {
    let (ptr, len) = copy_to_guest(&request_v5_muse());
    let packed = cc_lb_pdk_wasmtime::__private::run_filter_v5_view(ptr, len, |request| {
        assert!(matches!(
            request.native_pricing.provider,
            v5::ArchivedNativeCachePricingProvider::Muse
        ));
        FilterResponse {
            results: Box::new([]),
        }
    });

    free_response(packed);
}

#[test]
fn run_filter_v4_dispatches_owned_host_time_and_xai_pricing_provider() {
    let (ptr, len) = copy_to_guest(&request_v4_xai());
    let packed = cc_lb_pdk_wasmtime::__private::run_filter_v4(ptr, len, |request| {
        assert_eq!(request.now_unix_millis, 1_700_000_000_123);
        assert_eq!(
            request.native_pricing.provider,
            NativeCachePricingProviderV4::Xai
        );
        FilterResponse {
            results: Box::new([]),
        }
    });

    free_response(packed);
}

#[test]
fn run_filter_v4_dispatches_archived_host_time_and_xai_pricing_provider() {
    let (ptr, len) = copy_to_guest(&request_v4_xai());
    let packed = cc_lb_pdk_wasmtime::__private::run_filter_v4_view(ptr, len, |request| {
        assert_eq!(request.now_unix_millis.to_native(), 1_700_000_000_123);
        assert!(matches!(
            request.native_pricing.provider,
            ArchivedNativeCachePricingProviderV4::Xai
        ));
        FilterResponse {
            results: Box::new([]),
        }
    });

    free_response(packed);
}
