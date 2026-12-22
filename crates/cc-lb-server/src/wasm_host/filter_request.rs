use std::borrow::Cow;

use cc_lb_domain::{Principal, PrincipalKind, UpstreamCandidate};
use cc_lb_plugin_wire::schema::WireVersion;
use cc_lb_plugin_wire::{v2, v3, v4, v5};
use cc_lb_routing::RoutingContext;
use rkyv::rancor::{Error as RkyvError, Source as _};

use super::serialize_with_input_scratch;

pub(super) struct FilterWireRequest<'a> {
    pub ctx: &'a RoutingContext,
    pub principal: &'a Principal,
    pub claims: &'a [(String, Vec<u8>)],
    pub candidates: &'a [UpstreamCandidate],
    pub cookie_redaction: bool,
}

impl FilterWireRequest<'_> {
    pub(super) fn encode<R>(
        self,
        wire_version: WireVersion,
        with_bytes: impl for<'a> FnOnce(&'a [u8]) -> R,
    ) -> Result<R, RkyvError> {
        if !matches!(
            wire_version,
            WireVersion::V3 | WireVersion::V4 | WireVersion::V5
        ) {
            return Err(RkyvError::new(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!(
                    "filter wire version {} is unsupported",
                    wire_version.as_u8()
                ),
            )));
        }
        let principal_kind = principal_kind_to_wire(self.principal);
        let claim_refs: Vec<v3::ClaimRef<'_>> = self
            .claims
            .iter()
            .map(|(key, value)| v3::ClaimRef {
                key: key.as_str(),
                value: value.as_slice(),
            })
            .collect();
        let candidate_ids: Vec<String> = self
            .candidates
            .iter()
            .map(|candidate| candidate.upstream_id.to_string())
            .collect();
        let scrubbed_query = self.ctx.query.as_deref().map(scrub_query_api_key);
        let thread_id = self
            .ctx
            .thread_id
            .as_deref()
            .map(|value| v3::OptionalStrRef { value });
        let service_tier = self
            .ctx
            .requested_service_tier
            .as_deref()
            .map(|value| v3::OptionalStrRef { value });
        let query = scrubbed_query
            .as_deref()
            .map(|value| v3::OptionalStrRef { value });
        let principal = v3::PrincipalRef {
            id: self.principal.id.as_str(),
            kind: principal_kind,
            claims: &claim_refs,
        };
        let quota_refs: Vec<Vec<v2::SubscriptionQuotaSampleRef<'_>>> = self
            .candidates
            .iter()
            .map(|candidate| {
                candidate
                    .subscription_quotas
                    .iter()
                    .map(|quota| v2::SubscriptionQuotaSampleRef {
                        window: quota.window.as_str(),
                        utilization: quota.utilization,
                        resets_at_unix_secs: quota.resets_at_unix_secs,
                        status: quota
                            .status
                            .as_deref()
                            .map(|value| v3::OptionalStrRef { value }),
                        sample_kind: match quota.state {
                            cc_lb_domain::SubscriptionQuotaDataState::Fresh
                            | cc_lb_domain::SubscriptionQuotaDataState::Stale => "sample",
                            cc_lb_domain::SubscriptionQuotaDataState::Absent => "absent",
                            cc_lb_domain::SubscriptionQuotaDataState::Unobserved => "unobserved",
                        },
                        observed_at_unix_millis: quota.observed_at_unix_millis,
                    })
                    .collect()
            })
            .collect();
        let candidates: Vec<v3::UpstreamCandidateRef<'_>> = self
            .candidates
            .iter()
            .zip(candidate_ids.iter())
            .zip(quota_refs.iter())
            .map(|((candidate, upstream_id), quotas)| {
                let cache_score = candidate.cache_score.as_ref();
                v3::UpstreamCandidateRef {
                    upstream_id,
                    name: candidate.name.as_str(),
                    kind: candidate.kind.as_str(),
                    base_url: candidate
                        .base_url
                        .as_deref()
                        .map(|value| v3::OptionalStrRef { value }),
                    observed_at_unix_secs: candidate.observed_at_unix_secs,
                    predicted_cache_read_tokens: cache_score
                        .map(|score| score.predicted_cache_read_tokens)
                        .unwrap_or(0),
                    predicted_cache_creation_tokens_5m: cache_score
                        .map(|score| score.predicted_cache_creation_tokens_5m)
                        .unwrap_or(0),
                    predicted_cache_creation_tokens_1h: cache_score
                        .map(|score| score.predicted_cache_creation_tokens_1h)
                        .unwrap_or(0),
                    predicted_uncached_input_tokens: cache_score
                        .map(|score| score.predicted_uncached_input_tokens)
                        .unwrap_or(0),
                    plan_capacity_ratio: candidate.plan_capacity_ratio.unwrap_or(1.0),
                    organization_type: candidate.organization_type.as_deref().unwrap_or(""),
                    rate_limit_tier: candidate.rate_limit_tier.as_deref().unwrap_or(""),
                    seat_tier: candidate.seat_tier.as_deref().unwrap_or(""),
                    subscription_quotas: quotas,
                }
            })
            .collect();
        let projected_headers =
            project_downstream_headers(&self.ctx.downstream_headers, self.cookie_redaction);
        let headers: Vec<v3::HeaderRef<'_>> = projected_headers
            .iter()
            .map(|(name, value)| v3::HeaderRef {
                name,
                value: value.as_ref(),
            })
            .collect();
        let cache_pricing = v2::CachePricingSummaryRef {
            status: self.ctx.cache_pricing.status.as_str(),
            input_micros_per_million: self.ctx.cache_pricing.input_micros_per_million,
            cache_creation_5m_micros_per_million: self
                .ctx
                .cache_pricing
                .cache_creation_5m_micros_per_million,
            cache_creation_1h_micros_per_million: self
                .ctx
                .cache_pricing
                .cache_creation_1h_micros_per_million,
            cache_read_micros_per_million: self.ctx.cache_pricing.cache_read_micros_per_million,
        };
        let native_pricing = self.ctx.cache_pricing.native.as_ref();
        let (native_version, domain_provider, native_rate_refs) =
            native_pricing_parts(native_pricing);
        match wire_version {
            WireVersion::V3 => {
                let native_provider = match domain_provider {
                    cc_lb_domain::NativeCachePricingProvider::Unknown
                    | cc_lb_domain::NativeCachePricingProvider::Xai
                    | cc_lb_domain::NativeCachePricingProvider::Muse => {
                        v3::NativeCachePricingProvider::Unknown
                    }
                    cc_lb_domain::NativeCachePricingProvider::Anthropic => {
                        v3::NativeCachePricingProvider::Anthropic
                    }
                    cc_lb_domain::NativeCachePricingProvider::OpenAi => {
                        v3::NativeCachePricingProvider::OpenAi
                    }
                    cc_lb_domain::NativeCachePricingProvider::Gemini => {
                        v3::NativeCachePricingProvider::Gemini
                    }
                };
                serialize_with_input_scratch(
                    &v3::FilterRequestRef {
                        request_id: self.ctx.request_id.as_str(),
                        thread_id,
                        service_tier,
                        canonical_model_id: self.ctx.canonical_model_id.as_str(),
                        cache_pricing,
                        native_pricing: v3::NativeCachePricingRef {
                            version: native_version,
                            provider: native_provider,
                            rates: &native_rate_refs,
                        },
                        method: self.ctx.method.as_str(),
                        path: self.ctx.path.as_str(),
                        query,
                        headers: &headers,
                        body: self.ctx.body_bytes.as_ref(),
                        principal,
                        candidates: &candidates,
                    },
                    with_bytes,
                )
            }
            WireVersion::V4 => {
                let native_provider = match domain_provider {
                    cc_lb_domain::NativeCachePricingProvider::Unknown
                    | cc_lb_domain::NativeCachePricingProvider::Muse => {
                        v4::NativeCachePricingProvider::Unknown
                    }
                    cc_lb_domain::NativeCachePricingProvider::Anthropic => {
                        v4::NativeCachePricingProvider::Anthropic
                    }
                    cc_lb_domain::NativeCachePricingProvider::OpenAi => {
                        v4::NativeCachePricingProvider::OpenAi
                    }
                    cc_lb_domain::NativeCachePricingProvider::Gemini => {
                        v4::NativeCachePricingProvider::Gemini
                    }
                    cc_lb_domain::NativeCachePricingProvider::Xai => {
                        v4::NativeCachePricingProvider::Xai
                    }
                };
                serialize_with_input_scratch(
                    &v4::FilterRequestRef {
                        request_id: self.ctx.request_id.as_str(),
                        now_unix_millis: self.ctx.now_unix_millis,
                        thread_id,
                        service_tier,
                        canonical_model_id: self.ctx.canonical_model_id.as_str(),
                        cache_pricing,
                        native_pricing: v4::NativeCachePricingRef {
                            version: native_version,
                            provider: native_provider,
                            rates: &native_rate_refs,
                        },
                        method: self.ctx.method.as_str(),
                        path: self.ctx.path.as_str(),
                        query,
                        headers: &headers,
                        body: self.ctx.body_bytes.as_ref(),
                        principal,
                        candidates: &candidates,
                    },
                    with_bytes,
                )
            }
            WireVersion::V5 => {
                let native_provider = match domain_provider {
                    cc_lb_domain::NativeCachePricingProvider::Unknown => {
                        v5::NativeCachePricingProvider::Unknown
                    }
                    cc_lb_domain::NativeCachePricingProvider::Anthropic => {
                        v5::NativeCachePricingProvider::Anthropic
                    }
                    cc_lb_domain::NativeCachePricingProvider::OpenAi => {
                        v5::NativeCachePricingProvider::OpenAi
                    }
                    cc_lb_domain::NativeCachePricingProvider::Gemini => {
                        v5::NativeCachePricingProvider::Gemini
                    }
                    cc_lb_domain::NativeCachePricingProvider::Xai => {
                        v5::NativeCachePricingProvider::Xai
                    }
                    cc_lb_domain::NativeCachePricingProvider::Muse => {
                        v5::NativeCachePricingProvider::Muse
                    }
                };
                serialize_with_input_scratch(
                    &v5::FilterRequestRef {
                        request_id: self.ctx.request_id.as_str(),
                        now_unix_millis: self.ctx.now_unix_millis,
                        thread_id,
                        service_tier,
                        canonical_model_id: self.ctx.canonical_model_id.as_str(),
                        cache_pricing,
                        native_pricing: v5::NativeCachePricingRef {
                            version: native_version,
                            provider: native_provider,
                            rates: &native_rate_refs,
                        },
                        method: self.ctx.method.as_str(),
                        path: self.ctx.path.as_str(),
                        query,
                        headers: &headers,
                        body: self.ctx.body_bytes.as_ref(),
                        principal,
                        candidates: &candidates,
                    },
                    with_bytes,
                )
            }
            WireVersion::V2 => unreachable!("V2 filter rejected above"),
        }
    }
}

fn native_pricing_parts(
    native: Option<&cc_lb_domain::NativeCachePricing>,
) -> (
    u8,
    cc_lb_domain::NativeCachePricingProvider,
    Vec<v3::NativeCachePricingRateRef>,
) {
    let Some(native) = native else {
        return (
            1,
            cc_lb_domain::NativeCachePricingProvider::Unknown,
            Vec::new(),
        );
    };
    let rates = native
        .rates
        .iter()
        .map(|rate| v3::NativeCachePricingRateRef {
            component: match rate.component {
                cc_lb_domain::NativeCachePricingComponent::OrdinaryInput => {
                    v3::NativeCachePricingComponent::OrdinaryInput
                }
                cc_lb_domain::NativeCachePricingComponent::CachedInputRead => {
                    v3::NativeCachePricingComponent::CachedInputRead
                }
                cc_lb_domain::NativeCachePricingComponent::TotalWrite => {
                    v3::NativeCachePricingComponent::TotalWrite
                }
                cc_lb_domain::NativeCachePricingComponent::ExplicitResourceToken => {
                    v3::NativeCachePricingComponent::ExplicitResourceToken
                }
                cc_lb_domain::NativeCachePricingComponent::ExplicitResourceStorage => {
                    v3::NativeCachePricingComponent::ExplicitResourceStorage
                }
                cc_lb_domain::NativeCachePricingComponent::ExplicitResourceTtl => {
                    v3::NativeCachePricingComponent::ExplicitResourceTtl
                }
            },
            lifetime: rate.lifetime.map(|lifetime| match lifetime {
                cc_lb_domain::NativeCachePricingLifetime::ModelRetention => {
                    v3::NativeCachePricingLifetime::ModelRetention
                }
                cc_lb_domain::NativeCachePricingLifetime::ThirtyMinutes => {
                    v3::NativeCachePricingLifetime::ThirtyMinutes
                }
                cc_lb_domain::NativeCachePricingLifetime::OneHour => {
                    v3::NativeCachePricingLifetime::OneHour
                }
                cc_lb_domain::NativeCachePricingLifetime::TwelveHours => {
                    v3::NativeCachePricingLifetime::TwelveHours
                }
                cc_lb_domain::NativeCachePricingLifetime::ExplicitResourceTtl => {
                    v3::NativeCachePricingLifetime::ExplicitResourceTtl
                }
            }),
            status: match rate.status {
                cc_lb_domain::NativeCachePricingStatus::Known => {
                    v3::NativeCachePricingStatus::Known
                }
                cc_lb_domain::NativeCachePricingStatus::Unknown => {
                    v3::NativeCachePricingStatus::Unknown
                }
                cc_lb_domain::NativeCachePricingStatus::NotApplicable => {
                    v3::NativeCachePricingStatus::NotApplicable
                }
            },
            micros_per_million: rate.micros_per_million,
        })
        .collect();
    (native.version, native.provider, rates)
}

pub(super) fn principal_kind_to_wire(principal: &Principal) -> &'static str {
    match principal.kind {
        PrincipalKind::ApiKey => "api_key",
        PrincipalKind::OAuthSubject => "oauth_subject",
        PrincipalKind::InternalKey => "internal_key",
    }
}

pub(super) fn is_stripped_downstream_header(name: &str, cookie_redaction: bool) -> bool {
    let lower = name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "authorization"
            | "x-api-key"
            | "x-goog-api-key"
            | "api-key"
            | "x-openai-actor-authorization"
            | "host"
            | "proxy-authorization"
    ) || cc_lb_engine::is_ingress_proxy_header_name(lower.as_str())
    {
        return true;
    }
    cookie_redaction && lower == "cookie"
}

pub(super) fn project_downstream_headers<'a>(
    headers: &'a http::HeaderMap,
    cookie_redaction: bool,
) -> Vec<(&'a str, Cow<'a, [u8]>)> {
    let mut projected = Vec::new();
    for (name, value) in headers.iter() {
        if is_stripped_downstream_header(name.as_str(), cookie_redaction) {
            continue;
        }
        if *name == http::header::COOKIE {
            let Some(scrubbed) = cc_lb_engine::scrub_ingress_auth_cookie_bytes(value.as_bytes())
            else {
                continue;
            };
            projected.push((name.as_str(), scrubbed));
            continue;
        }
        projected.push((name.as_str(), Cow::Borrowed(value.as_bytes())));
    }
    projected
}

pub(super) fn scrub_query_api_key(query: &str) -> Cow<'_, str> {
    cc_lb_upstream::scrub_query_api_key(query)
}

#[cfg(test)]
#[path = "filter_request/tests.rs"]
mod tests;

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn strips_all_provider_credential_headers() {
        for name in [
            "Authorization",
            "x-api-key",
            "X-Goog-Api-Key",
            "api-key",
            "X-OpenAI-Actor-Authorization",
        ] {
            assert!(is_stripped_downstream_header(name, false), "{name}");
        }
    }

    #[test]
    fn strips_ingress_proxy_and_cdn_headers_without_cookie_redaction() {
        for name in [
            "cf-access-jwt-assertion",
            "cf-connecting-ip",
            "CF-Ray",
            "cdn-loop",
            "x-forwarded-for",
            "x-envoy-external-address",
        ] {
            assert!(is_stripped_downstream_header(name, false), "{name}");
        }
        assert!(is_stripped_downstream_header("cookie", true));
        assert!(!is_stripped_downstream_header("cookie", false));
        assert!(!is_stripped_downstream_header("originator", false));
    }

    #[test]
    fn scrubs_key_query_pairs_without_touching_other_parameters() {
        assert_eq!(
            scrub_query_api_key("foo=bar&key=secret&KEY=other&baz=qux"),
            "foo=bar&baz=qux"
        );
        assert_eq!(scrub_query_api_key("foo=bar"), "foo=bar");
    }

    #[test]
    fn filter_wire_scrubs_provider_headers_and_query_keys() {
        let mut headers = http::HeaderMap::new();
        headers.insert(
            "x-goog-api-key",
            http::HeaderValue::from_static("gemini-secret"),
        );
        headers.insert("api-key", http::HeaderValue::from_static("provider-secret"));
        headers.insert("x-request-id", http::HeaderValue::from_static("request"));
        let context = RoutingContext {
            request_id: "req-filter".to_owned(),
            now_unix_millis: 1_700_000_000_123,
            thread_id: None,
            requested_service_tier: None,
            downstream_headers: headers,
            method: http::Method::POST,
            path: "/v1/responses".to_owned(),
            query: Some("key=raw-secret&foo=bar&KEY=other".to_owned()),
            body_bytes: bytes::Bytes::from_static(b"{}"),
            canonical_model_id: "gpt-5".to_owned(),
            cache_pricing: cc_lb_domain::CachePricingSummary::default(),
        };
        let principal = Principal {
            id: "principal-filter".to_owned(),
            kind: PrincipalKind::ApiKey,
        };

        FilterWireRequest {
            ctx: &context,
            principal: &principal,
            claims: &[],
            candidates: &[],
            cookie_redaction: false,
        }
        .encode(WireVersion::V3, |bytes| {
            for secret in [
                b"raw-secret".as_slice(),
                b"other".as_slice(),
                b"gemini-secret".as_slice(),
                b"provider-secret".as_slice(),
            ] {
                assert!(
                    !bytes.windows(secret.len()).any(|window| window == secret),
                    "secret bytes found in V3 filter request"
                );
            }

            let archived =
                rkyv::access::<cc_lb_plugin_wire::v3::ArchivedFilterRequest, RkyvError>(bytes)
                    .expect("filter request");
            let query: Option<&str> = archived.query.as_ref().map(|value| &**value);
            assert_eq!(query, Some("foo=bar"));
            let header_names: Vec<&str> = archived
                .headers
                .iter()
                .map(|header| {
                    let name: &str = &header.name;
                    name
                })
                .collect();
            assert_eq!(header_names, vec!["x-request-id"]);
        })
        .expect("encode filter request");
    }

    #[test]
    fn filter_wire_preserves_query_shapes() {
        let principal = Principal {
            id: "principal-filter".to_owned(),
            kind: PrincipalKind::ApiKey,
        };

        for (input, expected) in [
            (None, None),
            (Some("key=secret&KEY=other"), Some("")),
            (
                Some("foo=bar&keyring=1&token=keep"),
                Some("foo=bar&keyring=1&token=keep"),
            ),
        ] {
            let context = RoutingContext {
                request_id: "req-filter-query-shape".to_owned(),
                now_unix_millis: 1_700_000_000_123,
                thread_id: None,
                requested_service_tier: None,
                downstream_headers: http::HeaderMap::new(),
                method: http::Method::POST,
                path: "/v1/responses".to_owned(),
                query: input.map(str::to_owned),
                body_bytes: bytes::Bytes::from_static(b"{}"),
                canonical_model_id: "gpt-5".to_owned(),
                cache_pricing: cc_lb_domain::CachePricingSummary::default(),
            };

            FilterWireRequest {
                ctx: &context,
                principal: &principal,
                claims: &[],
                candidates: &[],
                cookie_redaction: false,
            }
            .encode(WireVersion::V3, |bytes| {
                let archived =
                    rkyv::access::<cc_lb_plugin_wire::v3::ArchivedFilterRequest, RkyvError>(bytes)
                        .expect("filter request");
                let archived_query = archived.query.as_ref().map(|value| (**value).to_owned());

                assert_eq!(archived_query.as_deref(), expected);
            })
            .expect("encode filter request");
        }
    }

    #[test]
    fn filter_wire_scrubs_cf_access_cookies_when_cookie_redaction_disabled() {
        let mut headers = http::HeaderMap::new();
        headers.append(
            http::header::COOKIE,
            http::HeaderValue::from_static(
                "theme=dark; CF_Authorization=cf.jwt.secret; CF_AppSession=sess123; keep=yes",
            ),
        );
        headers.append(
            http::header::COOKIE,
            http::HeaderValue::from_static("CF_Authorization=solo"),
        );
        let context = RoutingContext {
            request_id: "req-filter-cookie".to_owned(),
            now_unix_millis: 1_700_000_000_123,
            thread_id: None,
            requested_service_tier: None,
            downstream_headers: headers,
            method: http::Method::POST,
            path: "/v1/responses".to_owned(),
            query: None,
            body_bytes: bytes::Bytes::from_static(b"{}"),
            canonical_model_id: "gpt-5".to_owned(),
            cache_pricing: cc_lb_domain::CachePricingSummary::default(),
        };
        let principal = Principal {
            id: "principal-filter".to_owned(),
            kind: PrincipalKind::ApiKey,
        };

        FilterWireRequest {
            ctx: &context,
            principal: &principal,
            claims: &[],
            candidates: &[],
            cookie_redaction: false,
        }
        .encode(WireVersion::V3, |bytes| {
            for secret in [
                b"cf.jwt.secret".as_slice(),
                b"sess123".as_slice(),
                b"solo".as_slice(),
            ] {
                assert!(
                    !bytes.windows(secret.len()).any(|window| window == secret),
                    "Access cookie bytes leaked into V3 filter request"
                );
            }
            let archived =
                rkyv::access::<cc_lb_plugin_wire::v3::ArchivedFilterRequest, RkyvError>(bytes)
                    .expect("filter request");
            let cookies: Vec<&[u8]> = archived
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case("cookie"))
                .map(|h| h.value.as_ref())
                .collect();
            assert_eq!(cookies, vec![b"theme=dark; keep=yes".as_slice()]);
        })
        .expect("encode filter request without cookie redaction");

        FilterWireRequest {
            ctx: &context,
            principal: &principal,
            claims: &[],
            candidates: &[],
            cookie_redaction: true,
        }
        .encode(WireVersion::V3, |bytes| {
            let archived =
                rkyv::access::<cc_lb_plugin_wire::v3::ArchivedFilterRequest, RkyvError>(bytes)
                    .expect("filter request");
            assert!(
                archived
                    .headers
                    .iter()
                    .all(|h| !h.name.eq_ignore_ascii_case("cookie")),
                "cookie_redaction = true must omit all Cookie headers"
            );
        })
        .expect("encode filter request with cookie redaction");
    }
}
