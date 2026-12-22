use super::*;

fn principal() -> Principal {
    Principal {
        id: "tenant-a".to_owned(),
        kind: PrincipalKind::ApiKey,
    }
}

fn context() -> RoutingContext {
    let mut headers = http::HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        http::HeaderValue::from_static("application/json"),
    );
    headers.insert(
        http::header::AUTHORIZATION,
        http::HeaderValue::from_static("Bearer secret"),
    );
    RoutingContext {
        request_id: "req-123".to_owned(),
        now_unix_millis: 1_700_000_000_123,
        thread_id: None,
        requested_service_tier: Some("priority".to_owned()),
        downstream_headers: headers,
        method: http::Method::POST,
        path: "/v1/messages".to_owned(),
        query: None,
        body_bytes: bytes::Bytes::from_static(b"{\"msg\":\"hi\"}"),
        canonical_model_id: "claude-fixture".to_owned(),
        cache_pricing: cc_lb_domain::CachePricingSummary::default(),
    }
}

#[test]
fn v3_encoding_includes_requested_service_tier_provider_kind_and_quota_sample() {
    let principal = principal();
    let context = context();
    let candidate = cc_lb_domain::UpstreamCandidate {
        upstream_id: uuid::Uuid::new_v4(),
        name: "gemini".to_owned(),
        kind: cc_lb_domain::UpstreamKind::GeminiOauth,
        subscription_quotas: vec![cc_lb_domain::SubscriptionQuotaCandidateSnapshot {
            window: "gemini_5h".to_owned(),
            state: cc_lb_domain::SubscriptionQuotaDataState::Fresh,
            source: Some("api".to_owned()),
            utilization: Some(0.25),
            status: Some("allowed".to_owned()),
            resets_at_unix_secs: Some(123),
            surpassed_threshold: None,
            representative_claim: None,
            disabled_reason: None,
            extra_usage_enabled: None,
            extra_usage_monthly_limit: None,
            extra_usage_used_credits: None,
            credits: None,
            observed_at_unix_millis: Some(456),
            max_staleness_secs: 60,
            fallback_available: None,
            overage_in_use: None,
            overage_period_monthly_utilization: None,
            upgrade_paths: None,
        }],
        observed_at_unix_secs: 10,
        cache_score: None,
        base_url: Some("https://generativelanguage.googleapis.com".to_owned()),
        plan_capacity_ratio: None,
        organization_type: None,
        rate_limit_tier: None,
        seat_tier: None,
    };
    FilterWireRequest {
        ctx: &context,
        principal: &principal,
        claims: &[],
        candidates: &[candidate],
        cookie_redaction: false,
    }
    .encode(WireVersion::V3, |bytes| {
        let archived =
            rkyv::access::<cc_lb_plugin_wire::v3::ArchivedFilterRequest, RkyvError>(bytes)
                .expect("archived V3");
        assert_eq!(archived.headers.len(), 1);
        let header_name: &str = &archived.headers[0].name;
        assert_eq!(header_name, "content-type");
        let tier: Option<&str> = archived.service_tier.as_ref().map(|value| &**value);
        assert_eq!(tier, Some("priority"));
        let candidate = &archived.candidates[0];
        assert_eq!(candidate.kind.as_ref(), "gemini_oauth");
        assert_eq!(
            candidate.base_url.as_ref().expect("base URL").as_ref(),
            "https://generativelanguage.googleapis.com"
        );
        assert_eq!(
            candidate.subscription_quotas[0].sample_kind.as_ref(),
            "sample"
        );
        assert_eq!(candidate.subscription_quotas[0].utilization, Some(0.25));
    })
    .expect("encode V3");
}

#[test]
fn v3_encoding_carries_provider_native_pricing_and_explicit_unknown_fallback() {
    let principal = principal();
    let mut native_ctx = context();
    native_ctx.cache_pricing.native = Some(cc_lb_domain::NativeCachePricing {
        version: 1,
        provider: cc_lb_domain::NativeCachePricingProvider::OpenAi,
        rates: vec![
            cc_lb_domain::NativeCachePricingRate {
                component: cc_lb_domain::NativeCachePricingComponent::OrdinaryInput,
                lifetime: None,
                status: cc_lb_domain::NativeCachePricingStatus::Known,
                micros_per_million: Some(2_000_000),
            },
            cc_lb_domain::NativeCachePricingRate {
                component: cc_lb_domain::NativeCachePricingComponent::TotalWrite,
                lifetime: Some(cc_lb_domain::NativeCachePricingLifetime::ThirtyMinutes),
                status: cc_lb_domain::NativeCachePricingStatus::Unknown,
                micros_per_million: None,
            },
        ],
    });
    FilterWireRequest {
        ctx: &native_ctx,
        principal: &principal,
        claims: &[],
        candidates: &[],
        cookie_redaction: false,
    }
    .encode(WireVersion::V3, |bytes| {
        let archived =
            rkyv::access::<cc_lb_plugin_wire::v3::ArchivedFilterRequest, RkyvError>(bytes)
                .expect("archived V3");
        let owned: cc_lb_plugin_wire::v3::FilterRequest =
            rkyv::deserialize::<cc_lb_plugin_wire::v3::FilterRequest, RkyvError>(archived)
                .expect("deserialize V3");
        assert_eq!(
            owned.native_pricing.provider,
            cc_lb_plugin_wire::v3::NativeCachePricingProvider::OpenAi
        );
        assert_eq!(owned.native_pricing.rates.len(), 2);
        assert_eq!(
            owned.native_pricing.rates[0].micros_per_million,
            Some(2_000_000)
        );
        assert_eq!(
            owned.native_pricing.rates[1].lifetime,
            Some(cc_lb_plugin_wire::v3::NativeCachePricingLifetime::ThirtyMinutes)
        );
    })
    .expect("encode V3");

    let mut fallback_ctx = context();
    fallback_ctx.cache_pricing.native = None;
    FilterWireRequest {
        ctx: &fallback_ctx,
        principal: &principal,
        claims: &[],
        candidates: &[],
        cookie_redaction: false,
    }
    .encode(WireVersion::V3, |bytes| {
        let archived =
            rkyv::access::<cc_lb_plugin_wire::v3::ArchivedFilterRequest, RkyvError>(bytes)
                .expect("archived V3 fallback");
        let owned: cc_lb_plugin_wire::v3::FilterRequest =
            rkyv::deserialize::<cc_lb_plugin_wire::v3::FilterRequest, RkyvError>(archived)
                .expect("deserialize V3 fallback");
        assert_eq!(
            owned.native_pricing.provider,
            cc_lb_plugin_wire::v3::NativeCachePricingProvider::Unknown
        );
        assert_eq!(owned.native_pricing.version, 1);
        assert!(owned.native_pricing.rates.is_empty());
    })
    .expect("encode V3 fallback");
}

#[test]
fn muse_native_pricing_downgrades_to_unknown_on_v3_and_v4_and_is_preserved_on_v5() {
    let principal = principal();
    let mut ctx = context();
    ctx.path = "/v1/responses".to_owned();
    ctx.canonical_model_id = "muse-spark-1.3".to_owned();
    ctx.cache_pricing.native = Some(cc_lb_domain::NativeCachePricing {
        version: 1,
        provider: cc_lb_domain::NativeCachePricingProvider::Muse,
        rates: vec![cc_lb_domain::NativeCachePricingRate {
            component: cc_lb_domain::NativeCachePricingComponent::CachedInputRead,
            lifetime: None,
            status: cc_lb_domain::NativeCachePricingStatus::Known,
            micros_per_million: Some(500_000),
        }],
    });
    let request = || FilterWireRequest {
        ctx: &ctx,
        principal: &principal,
        claims: &[],
        candidates: &[],
        cookie_redaction: false,
    };

    request()
        .encode(WireVersion::V3, |bytes| {
            let owned = rkyv::from_bytes::<cc_lb_plugin_wire::v3::FilterRequest, RkyvError>(bytes)
                .expect("decode V3 Muse");
            assert_eq!(
                owned.native_pricing.provider,
                cc_lb_plugin_wire::v3::NativeCachePricingProvider::Unknown
            );
            assert_eq!(
                owned.native_pricing.rates[0].micros_per_million,
                Some(500_000)
            );
        })
        .expect("encode V3 Muse");
    request()
        .encode(WireVersion::V4, |bytes| {
            let owned = rkyv::from_bytes::<cc_lb_plugin_wire::v4::FilterRequest, RkyvError>(bytes)
                .expect("decode V4 Muse");
            assert_eq!(
                owned.native_pricing.provider,
                cc_lb_plugin_wire::v4::NativeCachePricingProvider::Unknown
            );
            assert_eq!(
                owned.native_pricing.rates[0].micros_per_million,
                Some(500_000)
            );
        })
        .expect("encode V4 Muse");
    request()
        .encode(WireVersion::V5, |bytes| {
            let owned = rkyv::from_bytes::<cc_lb_plugin_wire::v5::FilterRequest, RkyvError>(bytes)
                .expect("decode V5 Muse");
            assert_eq!(owned.now_unix_millis, 1_700_000_000_123);
            assert_eq!(
                owned.native_pricing.provider,
                cc_lb_plugin_wire::v5::NativeCachePricingProvider::Muse
            );
            assert_eq!(
                owned.native_pricing.rates[0].micros_per_million,
                Some(500_000)
            );
        })
        .expect("encode V5 Muse");
    assert!(request().encode(WireVersion::V2, |_| ()).is_err());
}

#[test]
fn v5_preserves_every_earlier_native_pricing_provider() {
    use cc_lb_domain::NativeCachePricingProvider as Domain;
    use cc_lb_plugin_wire::v5::NativeCachePricingProvider as Wire;

    let principal = principal();
    for (domain, wire) in [
        (Domain::Unknown, Wire::Unknown),
        (Domain::Anthropic, Wire::Anthropic),
        (Domain::OpenAi, Wire::OpenAi),
        (Domain::Gemini, Wire::Gemini),
        (Domain::Xai, Wire::Xai),
    ] {
        let mut ctx = context();
        ctx.cache_pricing.native = Some(cc_lb_domain::NativeCachePricing {
            version: 1,
            provider: domain,
            rates: Vec::new(),
        });
        FilterWireRequest {
            ctx: &ctx,
            principal: &principal,
            claims: &[],
            candidates: &[],
            cookie_redaction: false,
        }
        .encode(WireVersion::V5, |bytes| {
            let owned = rkyv::from_bytes::<cc_lb_plugin_wire::v5::FilterRequest, RkyvError>(bytes)
                .expect("decode V5");
            assert_eq!(owned.native_pricing.provider, wire);
        })
        .expect("encode V5");
    }
}

#[test]
fn xai_native_pricing_downgrades_to_unknown_on_v3_and_preserves_xai_on_v4() {
    let principal = principal();
    let mut xai_ctx = context();
    xai_ctx.path = "/v1/responses".to_owned();
    xai_ctx.canonical_model_id = "grok-4".to_owned();
    xai_ctx.cache_pricing.native = Some(cc_lb_domain::NativeCachePricing {
        version: 1,
        provider: cc_lb_domain::NativeCachePricingProvider::Xai,
        rates: vec![
            cc_lb_domain::NativeCachePricingRate {
                component: cc_lb_domain::NativeCachePricingComponent::OrdinaryInput,
                lifetime: None,
                status: cc_lb_domain::NativeCachePricingStatus::Known,
                micros_per_million: Some(2_000_000),
            },
            cc_lb_domain::NativeCachePricingRate {
                component: cc_lb_domain::NativeCachePricingComponent::CachedInputRead,
                lifetime: None,
                status: cc_lb_domain::NativeCachePricingStatus::Known,
                micros_per_million: Some(500_000),
            },
        ],
    });

    FilterWireRequest {
        ctx: &xai_ctx,
        principal: &principal,
        claims: &[],
        candidates: &[],
        cookie_redaction: false,
    }
    .encode(WireVersion::V3, |bytes| {
        let archived =
            rkyv::access::<cc_lb_plugin_wire::v3::ArchivedFilterRequest, RkyvError>(bytes)
                .expect("archived V3 xAI");
        let owned: cc_lb_plugin_wire::v3::FilterRequest =
            rkyv::deserialize::<cc_lb_plugin_wire::v3::FilterRequest, RkyvError>(archived)
                .expect("deserialize V3 xAI");
        assert_eq!(
            owned.native_pricing.provider,
            cc_lb_plugin_wire::v3::NativeCachePricingProvider::Unknown
        );
        assert_eq!(owned.native_pricing.rates.len(), 2);
    })
    .expect("encode V3 xAI");

    FilterWireRequest {
        ctx: &xai_ctx,
        principal: &principal,
        claims: &[],
        candidates: &[],
        cookie_redaction: false,
    }
    .encode(WireVersion::V4, |bytes| {
        let archived =
            rkyv::access::<cc_lb_plugin_wire::v4::ArchivedFilterRequest, RkyvError>(bytes)
                .expect("archived V4 xAI");
        let owned: cc_lb_plugin_wire::v4::FilterRequest =
            rkyv::deserialize::<cc_lb_plugin_wire::v4::FilterRequest, RkyvError>(archived)
                .expect("deserialize V4 xAI");
        assert_eq!(owned.now_unix_millis, xai_ctx.now_unix_millis);
        assert_eq!(
            owned.native_pricing.provider,
            cc_lb_plugin_wire::v4::NativeCachePricingProvider::Xai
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
    })
    .expect("encode V4 xAI");

    let mut xai_zero_ctx = context();
    xai_zero_ctx.path = "/v1/responses".to_owned();
    xai_zero_ctx.canonical_model_id = "grok-3-mini".to_owned();
    xai_zero_ctx.cache_pricing.native = Some(cc_lb_domain::NativeCachePricing {
        version: 1,
        provider: cc_lb_domain::NativeCachePricingProvider::Xai,
        rates: vec![
            cc_lb_domain::NativeCachePricingRate {
                component: cc_lb_domain::NativeCachePricingComponent::OrdinaryInput,
                lifetime: None,
                status: cc_lb_domain::NativeCachePricingStatus::Known,
                micros_per_million: Some(300_000),
            },
            cc_lb_domain::NativeCachePricingRate {
                component: cc_lb_domain::NativeCachePricingComponent::CachedInputRead,
                lifetime: None,
                status: cc_lb_domain::NativeCachePricingStatus::Known,
                micros_per_million: Some(0),
            },
        ],
    });
    FilterWireRequest {
        ctx: &xai_zero_ctx,
        principal: &principal,
        claims: &[],
        candidates: &[],
        cookie_redaction: false,
    }
    .encode(WireVersion::V4, |bytes| {
        let archived =
            rkyv::access::<cc_lb_plugin_wire::v4::ArchivedFilterRequest, RkyvError>(bytes)
                .expect("archived V4 xAI zero");
        let owned: cc_lb_plugin_wire::v4::FilterRequest =
            rkyv::deserialize::<cc_lb_plugin_wire::v4::FilterRequest, RkyvError>(archived)
                .expect("deserialize V4 xAI zero");
        assert_eq!(
            owned.native_pricing.rates[1].status,
            cc_lb_plugin_wire::v4::NativeCachePricingStatus::Known
        );
        assert_eq!(owned.native_pricing.rates[1].micros_per_million, Some(0));
    })
    .expect("encode V4 xAI zero");
}
