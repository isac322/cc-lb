use cc_lb_plugin_wire::{WireSchema, v2, v3, v4, v5};
use rkyv::rancor::Error;

const V3_FILTER_DESCRIPTOR: &str = "FilterRequest{body:Box<[u8]>,cache_pricing:CachePricingSummary,candidates:Box<[UpstreamCandidate]>,canonical_model_id:Box<str>,headers:Box<[Header]>,method:Box<str>,native_pricing:NativeCachePricing,path:Box<str>,principal:Principal,query:Option<Box<str>>,request_id:Box<str>,service_tier:Option<Box<str>>,thread_id:Option<Box<str>}";
const V3_FILTER_REF_DESCRIPTOR: &str = "FilterRequestRef{body:&[u8],cache_pricing:CachePricingSummaryRef,candidates:&[UpstreamCandidateRef],canonical_model_id:&str,headers:&[HeaderRef],method:&str,native_pricing:NativeCachePricingRef,path:&str,principal:PrincipalRef,query:Option<OptionalStrRef>,request_id:&str,service_tier:Option<OptionalStrRef>,thread_id:Option<OptionalStrRef>}";
const V3_FILTER_FINGERPRINT: [u8; 32] = [
    189, 190, 212, 170, 251, 172, 215, 31, 37, 157, 206, 64, 62, 170, 229, 231, 38, 38, 84, 116,
    49, 92, 15, 163, 78, 149, 18, 135, 193, 162, 200, 128,
];
const V3_FILTER_REF_FINGERPRINT: [u8; 32] = [
    128, 157, 18, 42, 252, 19, 139, 246, 17, 48, 207, 5, 7, 38, 158, 3, 185, 48, 134, 156, 211, 16,
    234, 35, 231, 170, 164, 26, 78, 92, 231, 137,
];

fn native_pricing() -> v3::NativeCachePricing {
    v3::NativeCachePricing {
        version: 1,
        provider: v3::NativeCachePricingProvider::OpenAi,
        rates: Box::new([
            v3::NativeCachePricingRate {
                component: v3::NativeCachePricingComponent::OrdinaryInput,
                lifetime: None,
                status: v3::NativeCachePricingStatus::Known,
                micros_per_million: Some(2_000_000),
            },
            v3::NativeCachePricingRate {
                component: v3::NativeCachePricingComponent::CachedInputRead,
                lifetime: None,
                status: v3::NativeCachePricingStatus::Known,
                micros_per_million: Some(100_000),
            },
            v3::NativeCachePricingRate {
                component: v3::NativeCachePricingComponent::TotalWrite,
                lifetime: Some(v3::NativeCachePricingLifetime::ThirtyMinutes),
                status: v3::NativeCachePricingStatus::Known,
                micros_per_million: Some(2_500_000),
            },
            v3::NativeCachePricingRate {
                component: v3::NativeCachePricingComponent::ExplicitResourceStorage,
                lifetime: Some(v3::NativeCachePricingLifetime::ExplicitResourceTtl),
                status: v3::NativeCachePricingStatus::Unknown,
                micros_per_million: None,
            },
            v3::NativeCachePricingRate {
                component: v3::NativeCachePricingComponent::ExplicitResourceTtl,
                lifetime: Some(v3::NativeCachePricingLifetime::ExplicitResourceTtl),
                status: v3::NativeCachePricingStatus::NotApplicable,
                micros_per_million: None,
            },
        ]),
    }
}

fn v2_cache_pricing() -> v2::CachePricingSummary {
    v2::CachePricingSummary {
        status: Box::from("known"),
        input_micros_per_million: Some(2_000_000),
        cache_creation_5m_micros_per_million: None,
        cache_creation_1h_micros_per_million: None,
        cache_read_micros_per_million: Some(100_000),
    }
}

#[test]
fn v3_wire_version_is_parseable_and_host_supported_for_filter_and_shape() {
    assert_eq!(
        cc_lb_plugin_wire::WireVersion::from_u8(3),
        Some(cc_lb_plugin_wire::WireVersion::V3)
    );
    assert_eq!(cc_lb_plugin_wire::WireVersion::V3.as_str(), "v3");
    assert!(cc_lb_plugin_wire::schema::host_supports(
        cc_lb_plugin_wire::HookKind::Filter,
        cc_lb_plugin_wire::WireVersion::V3
    ));
    assert!(cc_lb_plugin_wire::schema::host_supports(
        cc_lb_plugin_wire::HookKind::Shape,
        cc_lb_plugin_wire::WireVersion::V3
    ));
    assert!(!cc_lb_plugin_wire::schema::host_supports(
        cc_lb_plugin_wire::HookKind::TransformResponse,
        cc_lb_plugin_wire::WireVersion::V3
    ));
    assert!(!cc_lb_plugin_wire::schema::host_supports(
        cc_lb_plugin_wire::HookKind::TransformSseEvent,
        cc_lb_plugin_wire::WireVersion::V3
    ));
}

#[test]
fn v3_filter_round_trips_native_pricing_context() {
    assert_eq!(
        <v3::FilterRequest as WireSchema>::DESCRIPTOR,
        V3_FILTER_DESCRIPTOR
    );
    assert_eq!(
        <v3::FilterRequest as WireSchema>::FINGERPRINT,
        V3_FILTER_FINGERPRINT
    );
    assert_eq!(
        <v3::FilterRequestRef<'_> as WireSchema>::DESCRIPTOR,
        V3_FILTER_REF_DESCRIPTOR
    );
    assert_eq!(
        <v3::FilterRequestRef<'_> as WireSchema>::FINGERPRINT,
        V3_FILTER_REF_FINGERPRINT
    );

    let request = v3::FilterRequest {
        request_id: Box::from("v3-filter-request"),
        thread_id: None,
        service_tier: None,
        canonical_model_id: Box::from("gpt-6.1-sol"),
        cache_pricing: v2_cache_pricing(),
        native_pricing: native_pricing(),
        method: Box::from("POST"),
        path: Box::from("/v1/responses"),
        query: None,
        headers: Box::new([]),
        body: Box::from(&b"{}"[..]),
        principal: v2::Principal {
            id: Box::from("tenant-a"),
            kind: Box::from("api_key"),
            claims: Box::new([]),
        },
        candidates: Box::new([]),
    };

    let bytes = rkyv::to_bytes::<Error>(&request).expect("encode v3");
    let archived = rkyv::access::<v3::ArchivedFilterRequest, Error>(&bytes).expect("access v3");
    let owned: v3::FilterRequest =
        rkyv::deserialize::<v3::FilterRequest, Error>(archived).expect("deserialize v3");
    assert_eq!(
        owned.native_pricing.provider,
        v3::NativeCachePricingProvider::OpenAi
    );
    assert_eq!(
        owned.native_pricing.rates[0].status,
        v3::NativeCachePricingStatus::Known
    );
    assert_eq!(
        owned.native_pricing.rates[2].lifetime,
        Some(v3::NativeCachePricingLifetime::ThirtyMinutes)
    );
    assert_eq!(
        owned.native_pricing.rates[3].status,
        v3::NativeCachePricingStatus::Unknown
    );
}

#[test]
fn v3_filter_borrowed_request_uses_owned_archived_layout() {
    let native = native_pricing();
    let rate_refs = native
        .rates
        .iter()
        .map(|rate| v3::NativeCachePricingRateRef {
            component: rate.component,
            lifetime: rate.lifetime,
            status: rate.status,
            micros_per_million: rate.micros_per_million,
        })
        .collect::<Vec<_>>();
    let request = v3::FilterRequestRef {
        request_id: "v3-filter-request",
        thread_id: None,
        service_tier: None,
        canonical_model_id: "gpt-6.1-sol",
        cache_pricing: v2::CachePricingSummaryRef {
            status: "known",
            input_micros_per_million: Some(2_000_000),
            cache_creation_5m_micros_per_million: None,
            cache_creation_1h_micros_per_million: None,
            cache_read_micros_per_million: Some(100_000),
        },
        native_pricing: v3::NativeCachePricingRef {
            version: native.version,
            provider: native.provider,
            rates: &rate_refs,
        },
        method: "POST",
        path: "/v1/responses",
        query: None,
        headers: &[],
        body: b"{}",
        principal: v2::PrincipalRef {
            id: "tenant-a",
            kind: "api_key",
            claims: &[],
        },
        candidates: &[],
    };
    let bytes = rkyv::to_bytes::<Error>(&request).expect("encode v3 ref");
    let archived = rkyv::access::<v3::ArchivedFilterRequest, Error>(&bytes).expect("access v3 ref");
    let owned: v3::FilterRequest =
        rkyv::deserialize::<v3::FilterRequest, Error>(archived).expect("deserialize v3 ref");
    assert_eq!(
        owned.native_pricing.provider,
        v3::NativeCachePricingProvider::OpenAi
    );
    assert_eq!(owned.native_pricing.rates.len(), 5);
    assert_eq!(
        owned.native_pricing.rates[2].lifetime,
        Some(v3::NativeCachePricingLifetime::ThirtyMinutes)
    );
}

#[test]
fn v4_wire_version_is_parseable_and_host_supported_for_filter_only() {
    assert_eq!(
        cc_lb_plugin_wire::WireVersion::from_u8(4),
        Some(cc_lb_plugin_wire::WireVersion::V4)
    );
    assert_eq!(cc_lb_plugin_wire::WireVersion::V4.as_str(), "v4");
    assert!(cc_lb_plugin_wire::schema::host_supports(
        cc_lb_plugin_wire::HookKind::Filter,
        cc_lb_plugin_wire::WireVersion::V4
    ));
    assert!(!cc_lb_plugin_wire::schema::host_supports(
        cc_lb_plugin_wire::HookKind::Shape,
        cc_lb_plugin_wire::WireVersion::V4
    ));
    assert!(!cc_lb_plugin_wire::schema::host_supports(
        cc_lb_plugin_wire::HookKind::TransformResponse,
        cc_lb_plugin_wire::WireVersion::V4
    ));
    assert!(!cc_lb_plugin_wire::schema::host_supports(
        cc_lb_plugin_wire::HookKind::TransformSseEvent,
        cc_lb_plugin_wire::WireVersion::V4
    ));
    assert!(!cc_lb_plugin_wire::schema::host_supports(
        cc_lb_plugin_wire::HookKind::TransformRealtimeFrame,
        cc_lb_plugin_wire::WireVersion::V4
    ));
    assert!(!cc_lb_plugin_wire::schema::host_supports(
        cc_lb_plugin_wire::HookKind::ShapeEnvelopeGemini,
        cc_lb_plugin_wire::WireVersion::V4
    ));
}

#[test]
fn v4_filter_fingerprints_include_xai_and_host_time_and_differ_from_v3() {
    let provider_enum_desc = "NativeCachePricingProvider[Unknown,Anthropic,OpenAi,Gemini,Xai]";
    assert!(<v4::NativeCachePricing as WireSchema>::DESCRIPTOR.contains(provider_enum_desc));
    assert!(<v4::NativeCachePricingRef<'_> as WireSchema>::DESCRIPTOR.contains(provider_enum_desc));
    assert!(<v4::FilterRequest as WireSchema>::DESCRIPTOR.contains(provider_enum_desc));
    assert!(<v4::FilterRequestRef<'_> as WireSchema>::DESCRIPTOR.contains(provider_enum_desc));
    assert!(<v4::FilterRequest as WireSchema>::DESCRIPTOR.contains(",now_unix_millis:u64,"));
    assert!(<v4::FilterRequestRef<'_> as WireSchema>::DESCRIPTOR.contains(",now_unix_millis:u64,"));

    assert_ne!(
        <v4::NativeCachePricing as WireSchema>::FINGERPRINT,
        <v3::NativeCachePricing as WireSchema>::FINGERPRINT
    );
    assert_ne!(
        <v4::NativeCachePricingRef<'_> as WireSchema>::FINGERPRINT,
        <v3::NativeCachePricingRef<'_> as WireSchema>::FINGERPRINT
    );
    assert_ne!(
        <v4::FilterRequest as WireSchema>::FINGERPRINT,
        <v3::FilterRequest as WireSchema>::FINGERPRINT
    );
    assert_ne!(
        <v4::FilterRequestRef<'_> as WireSchema>::FINGERPRINT,
        <v3::FilterRequestRef<'_> as WireSchema>::FINGERPRINT
    );
}

#[test]
fn v4_filter_round_trips_xai_native_pricing_context() {
    let request = v4::FilterRequest {
        request_id: Box::from("v4-filter-request"),
        now_unix_millis: 1_700_000_000_123,
        thread_id: None,
        service_tier: Some(Box::from("default")),
        canonical_model_id: Box::from("grok-4"),
        cache_pricing: v2_cache_pricing(),
        native_pricing: v4::NativeCachePricing {
            version: 1,
            provider: v4::NativeCachePricingProvider::Xai,
            rates: Box::new([
                v4::NativeCachePricingRate {
                    component: v4::NativeCachePricingComponent::OrdinaryInput,
                    lifetime: None,
                    status: v4::NativeCachePricingStatus::Known,
                    micros_per_million: Some(2_000_000),
                },
                v4::NativeCachePricingRate {
                    component: v4::NativeCachePricingComponent::CachedInputRead,
                    lifetime: None,
                    status: v4::NativeCachePricingStatus::Known,
                    micros_per_million: Some(500_000),
                },
            ]),
        },
        method: Box::from("POST"),
        path: Box::from("/v1/responses"),
        query: None,
        headers: Box::new([]),
        body: Box::from(&b"{}"[..]),
        principal: v4::Principal {
            id: Box::from("tenant-xai"),
            kind: Box::from("api_key"),
            claims: Box::new([]),
        },
        candidates: Box::new([]),
    };

    let bytes = rkyv::to_bytes::<Error>(&request).expect("encode v4");
    let archived = rkyv::access::<v4::ArchivedFilterRequest, Error>(&bytes).expect("access v4");
    let owned: v4::FilterRequest =
        rkyv::deserialize::<v4::FilterRequest, Error>(archived).expect("deserialize v4");
    assert_eq!(owned.now_unix_millis, 1_700_000_000_123);
    assert_eq!(
        owned.native_pricing.provider,
        v4::NativeCachePricingProvider::Xai
    );
    assert_eq!(owned.native_pricing.rates.len(), 2);
    assert_eq!(
        owned.native_pricing.rates[0].micros_per_million,
        Some(2_000_000)
    );
    assert_eq!(
        owned.native_pricing.rates[1].micros_per_million,
        Some(500_000)
    );
}

#[test]
fn published_wire_fingerprints_are_pinned() {
    let pins: [(&str, [u8; 32], [u8; 32]); 11] = [
        (
            "v2::ShapeRequest",
            <v2::ShapeRequest as WireSchema>::FINGERPRINT,
            [
                225, 241, 216, 235, 169, 190, 156, 114, 137, 40, 88, 241, 181, 4, 159, 122, 171,
                159, 175, 45, 138, 61, 90, 174, 86, 81, 186, 112, 95, 81, 191, 9,
            ],
        ),
        (
            "v2::TransformResponseRequest",
            <v2::TransformResponseRequest as WireSchema>::FINGERPRINT,
            [
                35, 16, 166, 200, 197, 165, 235, 130, 26, 131, 13, 248, 233, 171, 134, 247, 210,
                54, 8, 70, 208, 72, 201, 105, 172, 98, 134, 2, 255, 246, 221, 90,
            ],
        ),
        (
            "v2::TransformSseEventRequest",
            <v2::TransformSseEventRequest as WireSchema>::FINGERPRINT,
            [
                96, 25, 53, 87, 191, 144, 163, 176, 36, 247, 224, 115, 186, 69, 216, 159, 138, 99,
                207, 10, 187, 39, 148, 73, 198, 7, 67, 37, 38, 130, 198, 131,
            ],
        ),
        (
            "v2::TransformRealtimeFrameRequest",
            <v2::TransformRealtimeFrameRequest as WireSchema>::FINGERPRINT,
            [
                229, 253, 174, 215, 187, 102, 90, 55, 196, 35, 215, 249, 206, 164, 243, 103, 86,
                47, 46, 131, 98, 65, 191, 37, 26, 189, 20, 117, 224, 45, 127, 5,
            ],
        ),
        (
            "v2::ShapeEnvelopeGeminiRequest",
            <v2::ShapeEnvelopeGeminiRequest as WireSchema>::FINGERPRINT,
            [
                253, 192, 131, 2, 255, 118, 49, 214, 125, 3, 178, 185, 162, 118, 201, 59, 177, 200,
                176, 220, 239, 237, 119, 252, 167, 59, 185, 144, 136, 27, 239, 64,
            ],
        ),
        (
            "v3::FilterRequest",
            <v3::FilterRequest as WireSchema>::FINGERPRINT,
            V3_FILTER_FINGERPRINT,
        ),
        (
            "v3::ShapeContract",
            <v3::ShapeContract as WireSchema>::FINGERPRINT,
            [
                89, 142, 128, 70, 116, 153, 187, 10, 29, 62, 92, 233, 127, 136, 196, 96, 239, 189,
                124, 66, 85, 224, 144, 116, 24, 25, 47, 220, 167, 47, 29, 127,
            ],
        ),
        (
            "v4::FilterRequest",
            <v4::FilterRequest as WireSchema>::FINGERPRINT,
            [
                117, 22, 170, 255, 42, 146, 176, 94, 162, 4, 131, 64, 238, 129, 126, 84, 241, 148,
                117, 15, 94, 221, 125, 93, 93, 25, 217, 225, 158, 126, 247, 195,
            ],
        ),
        (
            "v4::FilterRequestRef",
            <v4::FilterRequestRef<'_> as WireSchema>::FINGERPRINT,
            [
                52, 241, 36, 95, 255, 196, 163, 253, 59, 116, 97, 168, 249, 206, 51, 210, 91, 174,
                115, 42, 57, 46, 76, 113, 19, 145, 214, 25, 48, 184, 169, 228,
            ],
        ),
        (
            "v5::FilterRequest",
            <v5::FilterRequest as WireSchema>::FINGERPRINT,
            [
                113, 67, 237, 241, 148, 131, 171, 10, 61, 202, 33, 168, 69, 3, 120, 77, 102, 77,
                144, 72, 122, 39, 74, 163, 27, 89, 252, 140, 166, 79, 102, 121,
            ],
        ),
        (
            "v5::FilterRequestRef",
            <v5::FilterRequestRef<'_> as WireSchema>::FINGERPRINT,
            [
                152, 159, 40, 210, 239, 19, 134, 165, 21, 23, 74, 73, 108, 45, 236, 134, 122, 225,
                74, 4, 121, 105, 127, 6, 143, 45, 86, 97, 200, 105, 4, 161,
            ],
        ),
    ];
    for (name, actual, expected) in pins {
        assert_eq!(actual, expected, "{name} fingerprint changed");
    }
}

#[test]
fn v5_is_filter_only_and_inlines_muse_without_touching_v4() {
    for hook in cc_lb_plugin_wire::HookKind::ALL {
        assert_eq!(
            cc_lb_plugin_wire::schema::host_supports(*hook, cc_lb_plugin_wire::WireVersion::V5),
            *hook == cc_lb_plugin_wire::HookKind::Filter,
            "{hook}"
        );
    }
    let provider_enum_desc = "NativeCachePricingProvider[Unknown,Anthropic,OpenAi,Gemini,Xai,Muse]";
    assert!(<v5::NativeCachePricing as WireSchema>::DESCRIPTOR.contains(provider_enum_desc));
    assert!(<v5::NativeCachePricingRef<'_> as WireSchema>::DESCRIPTOR.contains(provider_enum_desc));
    assert!(<v5::FilterRequest as WireSchema>::DESCRIPTOR.contains(provider_enum_desc));
    assert!(<v5::FilterRequestRef<'_> as WireSchema>::DESCRIPTOR.contains(provider_enum_desc));
    assert!(!<v4::FilterRequest as WireSchema>::DESCRIPTOR.contains("Muse"));
}

#[test]
fn v5_filter_borrowed_request_uses_owned_archived_layout() {
    let rate_refs = [v5::NativeCachePricingRateRef {
        component: v5::NativeCachePricingComponent::CachedInputRead,
        lifetime: None,
        status: v5::NativeCachePricingStatus::Known,
        micros_per_million: Some(500_000),
    }];
    let request = v5::FilterRequestRef {
        request_id: "v5-filter-request",
        now_unix_millis: 1_700_000_000_123,
        thread_id: None,
        service_tier: Some(v5::OptionalStrRef { value: "default" }),
        canonical_model_id: "muse-spark-1.3",
        cache_pricing: v5::CachePricingSummaryRef {
            status: "known",
            input_micros_per_million: Some(2_000_000),
            cache_creation_5m_micros_per_million: None,
            cache_creation_1h_micros_per_million: None,
            cache_read_micros_per_million: Some(500_000),
        },
        native_pricing: v5::NativeCachePricingRef {
            version: 1,
            provider: v5::NativeCachePricingProvider::Muse,
            rates: &rate_refs,
        },
        method: "POST",
        path: "/v1/responses",
        query: None,
        headers: &[],
        body: b"{}",
        principal: v5::PrincipalRef {
            id: "tenant-muse",
            kind: "api_key",
            claims: &[],
        },
        candidates: &[],
    };
    let bytes = rkyv::to_bytes::<Error>(&request).expect("encode v5 ref");
    let owned = rkyv::from_bytes::<v5::FilterRequest, Error>(&bytes).expect("decode v5 ref");
    assert_eq!(owned.now_unix_millis, 1_700_000_000_123);
    assert_eq!(owned.canonical_model_id.as_ref(), "muse-spark-1.3");
    assert_eq!(owned.principal.id.as_ref(), "tenant-muse");
    assert_eq!(
        owned.native_pricing.provider,
        v5::NativeCachePricingProvider::Muse
    );
    assert_eq!(
        owned.native_pricing.rates[0].micros_per_million,
        Some(500_000)
    );

    let owned_bytes = rkyv::to_bytes::<Error>(&owned).expect("encode owned v5");
    let round_tripped =
        rkyv::from_bytes::<v5::FilterRequest, Error>(&owned_bytes).expect("decode owned v5");
    assert_eq!(round_tripped.native_pricing, owned.native_pricing);
}

#[test]
fn v4_filter_borrowed_request_uses_owned_archived_layout() {
    let rate_refs = [
        v4::NativeCachePricingRateRef {
            component: v4::NativeCachePricingComponent::OrdinaryInput,
            lifetime: None,
            status: v4::NativeCachePricingStatus::Known,
            micros_per_million: Some(2_000_000),
        },
        v4::NativeCachePricingRateRef {
            component: v4::NativeCachePricingComponent::CachedInputRead,
            lifetime: None,
            status: v4::NativeCachePricingStatus::Known,
            micros_per_million: Some(500_000),
        },
    ];
    let request = v4::FilterRequestRef {
        request_id: "v4-filter-request",
        now_unix_millis: 1_700_000_000_456,
        thread_id: None,
        service_tier: Some(v4::OptionalStrRef { value: "default" }),
        canonical_model_id: "grok-4",
        cache_pricing: v4::CachePricingSummaryRef {
            status: "known",
            input_micros_per_million: Some(2_000_000),
            cache_creation_5m_micros_per_million: None,
            cache_creation_1h_micros_per_million: None,
            cache_read_micros_per_million: Some(500_000),
        },
        native_pricing: v4::NativeCachePricingRef {
            version: 1,
            provider: v4::NativeCachePricingProvider::Xai,
            rates: &rate_refs,
        },
        method: "POST",
        path: "/v1/responses",
        query: None,
        headers: &[],
        body: b"{}",
        principal: v4::PrincipalRef {
            id: "tenant-xai",
            kind: "api_key",
            claims: &[],
        },
        candidates: &[],
    };
    let bytes = rkyv::to_bytes::<Error>(&request).expect("encode v4 ref");
    let archived = rkyv::access::<v4::ArchivedFilterRequest, Error>(&bytes).expect("access v4 ref");
    let owned: v4::FilterRequest =
        rkyv::deserialize::<v4::FilterRequest, Error>(archived).expect("deserialize v4 ref");
    assert_eq!(owned.now_unix_millis, 1_700_000_000_456);
    assert_eq!(
        owned.native_pricing.provider,
        v4::NativeCachePricingProvider::Xai
    );
    assert_eq!(owned.native_pricing.rates.len(), 2);
    assert_eq!(
        owned.native_pricing.rates[1].micros_per_million,
        Some(500_000)
    );
}
