use std::sync::Arc;

use cc_lb_plugin_wire::schema::{HookKind, ProviderFamily};
use cc_lb_plugin_wire::v2::{
    ArchivedFilterResponse as ArchivedFilterResponseV2,
    CachePricingSummary as CachePricingSummaryV2,
};
use cc_lb_plugin_wire::v3::{
    self, FilterRequest as FilterRequestV3, NativeCachePricing, NativeCachePricingComponent,
    NativeCachePricingLifetime, NativeCachePricingProvider, NativeCachePricingRate,
    NativeCachePricingStatus,
};
use cc_lb_plugin_wire::v4::{
    self, FilterRequest as FilterRequestV4, NativeCachePricing as NativeCachePricingV4,
    NativeCachePricingProvider as NativeCachePricingProviderV4,
};
use cc_lb_plugin_wire::v5;
use rkyv::rancor::Error as RkyvError;
use rkyv::util::AlignedVec;

use crate::cache::call_hook_export_scoped;
use crate::cell::PluginCell;
use crate::error::WasmtimeRuntimeError;

use super::{map_probe_call_error, probe_failed, sample_body, sample_model, sample_path};

pub(super) fn probe_filter_v3(
    cell: &Arc<PluginCell>,
    provider: ProviderFamily,
    export: &str,
) -> Result<(), WasmtimeRuntimeError> {
    let input =
        rkyv::to_bytes::<RkyvError>(&sample_filter_request_v3(provider)).map_err(|error| {
            probe_failed(
                HookKind::Filter,
                format!("encode V3 FilterRequest: {error}"),
            )
        })?;
    probe_filter_encoded(cell, export, "V3", input.as_slice())
}

pub(super) fn probe_filter_v4(
    cell: &Arc<PluginCell>,
    provider: ProviderFamily,
    export: &str,
) -> Result<(), WasmtimeRuntimeError> {
    let input =
        rkyv::to_bytes::<RkyvError>(&sample_filter_request_v4(provider)).map_err(|error| {
            probe_failed(
                HookKind::Filter,
                format!("encode V4 FilterRequest: {error}"),
            )
        })?;
    probe_filter_encoded(cell, export, "V4", input.as_slice())
}

pub(super) fn probe_filter_v5(
    cell: &Arc<PluginCell>,
    provider: ProviderFamily,
    export: &str,
) -> Result<(), WasmtimeRuntimeError> {
    let input =
        rkyv::to_bytes::<RkyvError>(&sample_filter_request_v5(provider)).map_err(|error| {
            probe_failed(
                HookKind::Filter,
                format!("encode V5 FilterRequest: {error}"),
            )
        })?;
    probe_filter_encoded(cell, export, "V5", input.as_slice())
}

fn probe_filter_encoded(
    cell: &Arc<PluginCell>,
    export: &str,
    version_label: &str,
    input: &[u8],
) -> Result<(), WasmtimeRuntimeError> {
    let output = call_hook_export_scoped(cell, input, HookKind::Filter, export, <[u8]>::to_vec)
        .map_err(|error| map_probe_call_error(HookKind::Filter, error))?;
    let mut aligned = AlignedVec::<16>::with_capacity(output.len());
    aligned.extend_from_slice(&output);
    rkyv::access::<ArchivedFilterResponseV2, RkyvError>(&aligned).map_err(|error| {
        probe_failed(
            HookKind::Filter,
            format!("decode {version_label} FilterResponse: {error}"),
        )
    })?;
    Ok(())
}

fn sample_filter_request_v3(provider: ProviderFamily) -> FilterRequestV3 {
    FilterRequestV3 {
        request_id: Box::from("probe-req-1"),
        thread_id: None,
        service_tier: Some(Box::from("priority")),
        canonical_model_id: Box::from(sample_model(provider)),
        cache_pricing: CachePricingSummaryV2 {
            status: Box::from("unknown"),
            input_micros_per_million: None,
            cache_creation_5m_micros_per_million: None,
            cache_creation_1h_micros_per_million: None,
            cache_read_micros_per_million: None,
        },
        native_pricing: NativeCachePricing {
            version: 1,
            provider: match provider {
                ProviderFamily::Anthropic => NativeCachePricingProvider::Anthropic,
                ProviderFamily::Openai => NativeCachePricingProvider::OpenAi,
                ProviderFamily::Gemini => NativeCachePricingProvider::Gemini,
                ProviderFamily::Xai | ProviderFamily::Muse => NativeCachePricingProvider::Unknown,
            },
            rates: if matches!(provider, ProviderFamily::Xai | ProviderFamily::Muse) {
                Box::new([])
            } else {
                Box::new([
                    NativeCachePricingRate {
                        component: NativeCachePricingComponent::OrdinaryInput,
                        lifetime: None,
                        status: NativeCachePricingStatus::Known,
                        micros_per_million: Some(2_000_000),
                    },
                    NativeCachePricingRate {
                        component: NativeCachePricingComponent::TotalWrite,
                        lifetime: Some(NativeCachePricingLifetime::ThirtyMinutes),
                        status: NativeCachePricingStatus::Unknown,
                        micros_per_million: None,
                    },
                ])
            },
        },
        method: Box::from("POST"),
        path: Box::from(sample_path(provider)),
        query: None,
        headers: Box::new([v3::Header {
            name: Box::from("content-type"),
            value: Box::from(br#"application/json"# as &[u8]),
        }]),
        body: Box::from(sample_body(provider)),
        principal: v3::Principal {
            id: Box::from("probe-principal"),
            kind: Box::from("api_key"),
            claims: Box::new([]),
        },
        candidates: Box::new([]),
    }
}

pub(crate) fn sample_filter_request_v4(provider: ProviderFamily) -> FilterRequestV4 {
    FilterRequestV4 {
        request_id: Box::from("probe-req-1"),
        now_unix_millis: 1_700_000_000_123,
        thread_id: None,
        service_tier: Some(Box::from("priority")),
        canonical_model_id: Box::from(sample_model(provider)),
        cache_pricing: CachePricingSummaryV2 {
            status: Box::from("unknown"),
            input_micros_per_million: None,
            cache_creation_5m_micros_per_million: None,
            cache_creation_1h_micros_per_million: None,
            cache_read_micros_per_million: None,
        },
        native_pricing: NativeCachePricingV4 {
            version: 1,
            provider: match provider {
                ProviderFamily::Anthropic => NativeCachePricingProviderV4::Anthropic,
                ProviderFamily::Openai => NativeCachePricingProviderV4::OpenAi,
                ProviderFamily::Gemini => NativeCachePricingProviderV4::Gemini,
                ProviderFamily::Xai => NativeCachePricingProviderV4::Xai,
                ProviderFamily::Muse => NativeCachePricingProviderV4::Unknown,
            },
            rates: if provider == ProviderFamily::Muse {
                Box::new([])
            } else if provider == ProviderFamily::Xai {
                Box::new([
                    v4::NativeCachePricingRate {
                        component: NativeCachePricingComponent::OrdinaryInput,
                        lifetime: None,
                        status: NativeCachePricingStatus::Known,
                        micros_per_million: Some(2_000_000),
                    },
                    v4::NativeCachePricingRate {
                        component: NativeCachePricingComponent::CachedInputRead,
                        lifetime: None,
                        status: NativeCachePricingStatus::Known,
                        micros_per_million: Some(500_000),
                    },
                ])
            } else {
                Box::new([
                    v4::NativeCachePricingRate {
                        component: NativeCachePricingComponent::OrdinaryInput,
                        lifetime: None,
                        status: NativeCachePricingStatus::Known,
                        micros_per_million: Some(2_000_000),
                    },
                    v4::NativeCachePricingRate {
                        component: NativeCachePricingComponent::TotalWrite,
                        lifetime: Some(NativeCachePricingLifetime::ThirtyMinutes),
                        status: NativeCachePricingStatus::Unknown,
                        micros_per_million: None,
                    },
                ])
            },
        },
        method: Box::from("POST"),
        path: Box::from(sample_path(provider)),
        query: None,
        headers: Box::new([v4::Header {
            name: Box::from("content-type"),
            value: Box::from(br#"application/json"# as &[u8]),
        }]),
        body: Box::from(sample_body(provider)),
        principal: v4::Principal {
            id: Box::from("probe-principal"),
            kind: Box::from("api_key"),
            claims: Box::new([]),
        },
        candidates: Box::new([]),
    }
}

pub(crate) fn sample_filter_request_v5(provider: ProviderFamily) -> v5::FilterRequest {
    let v4_request = sample_filter_request_v4(provider);
    v5::FilterRequest {
        request_id: v4_request.request_id,
        now_unix_millis: v4_request.now_unix_millis,
        thread_id: v4_request.thread_id,
        service_tier: v4_request.service_tier,
        canonical_model_id: v4_request.canonical_model_id,
        cache_pricing: v4_request.cache_pricing,
        native_pricing: v5::NativeCachePricing {
            version: 1,
            provider: match provider {
                ProviderFamily::Anthropic => v5::NativeCachePricingProvider::Anthropic,
                ProviderFamily::Openai => v5::NativeCachePricingProvider::OpenAi,
                ProviderFamily::Gemini => v5::NativeCachePricingProvider::Gemini,
                ProviderFamily::Xai => v5::NativeCachePricingProvider::Xai,
                ProviderFamily::Muse => v5::NativeCachePricingProvider::Muse,
            },
            rates: if provider == ProviderFamily::Muse {
                Box::new([
                    v5::NativeCachePricingRate {
                        component: NativeCachePricingComponent::OrdinaryInput,
                        lifetime: None,
                        status: NativeCachePricingStatus::Known,
                        micros_per_million: Some(2_000_000),
                    },
                    v5::NativeCachePricingRate {
                        component: NativeCachePricingComponent::CachedInputRead,
                        lifetime: None,
                        status: NativeCachePricingStatus::Known,
                        micros_per_million: Some(500_000),
                    },
                ])
            } else {
                v4_request.native_pricing.rates
            },
        },
        method: v4_request.method,
        path: v4_request.path,
        query: v4_request.query,
        headers: v4_request.headers,
        body: v4_request.body,
        principal: v4_request.principal,
        candidates: v4_request.candidates,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_filter_requests_identify_muse_pricing_only_on_v5() {
        let v3_muse = sample_filter_request_v3(ProviderFamily::Muse);
        assert_eq!(
            v3_muse.native_pricing.provider,
            NativeCachePricingProvider::Unknown
        );
        assert!(v3_muse.native_pricing.rates.is_empty());

        let v4_muse = sample_filter_request_v4(ProviderFamily::Muse);
        assert_eq!(
            v4_muse.native_pricing.provider,
            NativeCachePricingProviderV4::Unknown
        );
        assert!(v4_muse.native_pricing.rates.is_empty());

        let v5_muse = sample_filter_request_v5(ProviderFamily::Muse);
        assert_eq!(
            v5_muse.native_pricing.provider,
            v5::NativeCachePricingProvider::Muse
        );
        assert_eq!(v5_muse.canonical_model_id.as_ref(), "muse-spark-1.3");
        assert_eq!(v5_muse.native_pricing.rates.len(), 2);

        let v5_xai = sample_filter_request_v5(ProviderFamily::Xai);
        assert_eq!(
            v5_xai.native_pricing.provider,
            v5::NativeCachePricingProvider::Xai
        );
        assert_eq!(v5_xai.native_pricing.rates.len(), 2);
    }

    #[test]
    fn sample_filter_requests_v3_and_v4_distinguish_xai_pricing_provider() {
        let v3_xai = sample_filter_request_v3(ProviderFamily::Xai);
        assert_eq!(
            v3_xai.native_pricing.provider,
            NativeCachePricingProvider::Unknown
        );
        assert!(v3_xai.native_pricing.rates.is_empty());

        let v4_xai = sample_filter_request_v4(ProviderFamily::Xai);
        assert_eq!(
            v4_xai.native_pricing.provider,
            NativeCachePricingProviderV4::Xai
        );
        assert_eq!(v4_xai.native_pricing.rates.len(), 2);
        assert_eq!(
            v4_xai.native_pricing.rates[0].component,
            NativeCachePricingComponent::OrdinaryInput
        );
        assert_eq!(
            v4_xai.native_pricing.rates[0].micros_per_million,
            Some(2_000_000)
        );
        assert_eq!(
            v4_xai.native_pricing.rates[1].component,
            NativeCachePricingComponent::CachedInputRead
        );
        assert_eq!(
            v4_xai.native_pricing.rates[1].micros_per_million,
            Some(500_000)
        );
    }
}
