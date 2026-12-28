use std::path::PathBuf;

use super::{ConformanceSuite, fixtures};
use cc_lb_plugin_wire::{
    ProviderFamily, WireVersion,
    schema::{HookKind, WireSchema},
    v2, v3, v4, v5,
};
use rkyv::rancor::Error as RkyvError;

fn wasm_fixture_path(file_name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates directory")
        .parent()
        .expect("workspace root")
        .join("target/wasm32-unknown-unknown/release")
        .join(file_name)
}

fn append_leb(bytes: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        bytes.push(if value == 0 { byte } else { byte | 0x80 });
        if value == 0 {
            break;
        }
    }
}

fn custom_section(bytes: &mut Vec<u8>, name: &str, data: &[u8]) {
    let mut payload = Vec::new();
    append_leb(&mut payload, name.len());
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(data);
    bytes.push(0);
    append_leb(bytes, payload.len());
    bytes.extend_from_slice(&payload);
}

fn frame_module(
    providers: &[ProviderFamily],
    result: &cc_lb_plugin_wire::v2::TransformRealtimeFrameResult,
    malformed_at_input_len: Option<usize>,
    active: bool,
) -> Vec<u8> {
    let output = rkyv::to_bytes::<RkyvError>(result).expect("encode frame fixture result");
    let data: String = output.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let valid_ret = cc_lb_plugin_wire::schema::pack_ret(16, output.len() as u32) as i64;
    let malformed_ret = cc_lb_plugin_wire::schema::pack_ret(1024, 1) as i64;
    let exports: String = providers
        .iter()
        .map(|provider| {
            let suffix = provider.as_str();
            let body = match malformed_at_input_len {
                Some(len) => format!(
                    "local.get 1 i32.const {len} i32.eq \
                     if (result i64) i64.const {malformed_ret} \
                     else i64.const {valid_ret} end"
                ),
                None => format!("i64.const {valid_ret}"),
            };
            format!(
                "(func (export \"cc_lb_transform_realtime_frame_{suffix}\") \
                 (param i32 i32) (result i64) {body})"
            )
        })
        .collect();
    let mut bytes = wat::parse_str(format!(
        "(module (memory (export \"memory\") 1) \
         (data (i32.const 16) \"{data}\") \
         (data (i32.const 1024) \"\\00\") \
         (func (export \"cc_lb_alloc\") (param i32 i32) (result i32) i32.const 8192) \
         (func (export \"cc_lb_free\") (param i32 i32 i32)) {exports})"
    ))
    .expect("valid frame fixture");
    let mut hooks_json = String::from("{");
    for (index, provider) in providers.iter().enumerate() {
        if index != 0 {
            hooks_json.push(',');
        }
        let hook = HookKind::TransformRealtimeFrame.qualified_export_name(*provider);
        hooks_json.push_str(&format!(
            "\"{}\":{{\"wire_version\":2,\"description\":\"conformance realtime frame\",\"usage\":\"conformance realtime frame\",\"mode\":\"{}\"}}",
            hook.strip_prefix("cc_lb_").expect("qualified hook prefix"),
            if active { "active" } else { "noop" },
        ));
    }
    hooks_json.push('}');
    let metadata = format!(
        "{{\"name\":\"conformance-frame\",\"version\":\"1.0.0\",\"description\":\"conformance realtime frame\",\"usage\":\"conformance realtime frame\",\"hooks\":{hooks_json}}}"
    );
    custom_section(&mut bytes, "cc_lb.plugin.v2", metadata.as_bytes());
    custom_section(
        &mut bytes,
        "cc_lb.schema.transform_realtime_frame.v2",
        &<cc_lb_plugin_wire::v2::TransformRealtimeFrameRequest as WireSchema>::FINGERPRINT,
    );
    bytes
}

#[test]
fn run_sends_priority_service_tier_to_filter() {
    // Given
    let wasm = std::fs::read(wasm_fixture_path("wasmtime_filter_service_tier.wasm"))
        .expect("runtime build script produces filter service-tier fixture");
    let suite = ConformanceSuite::for_filter_provider(&wasm, ProviderFamily::Anthropic);

    // When / Then
    suite.run();
}

#[test]
fn run_exercises_cache_aware_filter() {
    // Given
    let wasm = std::fs::read(wasm_fixture_path("cache_aware_wasmtime.wasm"))
        .expect("runtime build script produces cache-aware filter fixture");
    let suite = ConformanceSuite::for_filter(&wasm);

    // When / Then
    suite.run();
}

#[test]
fn dual_slot_artifact_preserves_native_requests_and_independent_roles() {
    use std::collections::HashSet;

    use super::ShapeWireRequest;
    use cc_lb_runtime_wasmtime::{RuntimeSlotKey, RuntimeSlotRole, WasmPluginWireDispatch};

    let wasm = std::fs::read(wasm_fixture_path("wasmtime_dual_slot.wasm"))
        .expect("runtime build script must produce the dual-slot fixture");
    let cases: [(ProviderFamily, &str, &[u8]); 4] = [
        (
            ProviderFamily::Openai,
            "/v1/responses",
            br#"{"model":"gpt-4.1","input":[{"role":"user","content":"keep  two spaces"}],"stream":false}"#,
        ),
        (
            ProviderFamily::Gemini,
            "/v1beta/models/gemini-2.5-flash:generateContent",
            br#"{"contents":[{"role":"user","parts":[{"text":"keep  two spaces"}]}],"generationConfig":{"temperature":0.25}}"#,
        ),
        (
            ProviderFamily::Xai,
            "/v1/responses",
            br#"{"model":"grok-4","input":[{"role":"user","content":"keep  two spaces"}],"stream":false}"#,
        ),
        (
            ProviderFamily::Muse,
            "/v1/responses",
            br#"{"model":"muse-spark-1.3","input":[{"role":"user","content":"keep  two spaces"}],"stream":false}"#,
        ),
    ];

    for (provider, path, raw_body) in cases {
        let suite = ConformanceSuite::for_filter_provider(&wasm, provider)
            .with_plugin_name("dual-slot-conformance");
        let session = suite.session();
        let runtime = session.runtime();
        let shape_key = RuntimeSlotKey::new(
            session.slot_key().principal.clone(),
            session.slot_key().plugin.clone(),
            RuntimeSlotRole::Shape,
        );
        let shape_slot = runtime
            .register_shape(shape_key.clone(), "dual-slot-conformance", &wasm)
            .expect("same artifact and principal must register in both roles");
        assert!(runtime.get_slot(session.slot_key()).is_some());
        assert!(runtime.get_slot(&shape_key).is_some());
        assert_ne!(session.slot_key(), &shape_key);
        let shape_dispatch = WasmPluginWireDispatch::from_slot(shape_slot, runtime.config_arc())
            .for_provider(provider)
            .expect("dual-slot fixture exports the selected shape provider");

        let mut filter_request = fixtures::sample_filter_request_v3(provider);
        filter_request.path = Box::from(path);
        filter_request.body = Box::from(raw_body);
        let accepted = session.call_filter_wire(filter_request.clone());
        assert_eq!(accepted.results.len(), 1);
        assert_eq!(
            accepted.results[0].upstream_id.as_ref(),
            "conformance-upstream"
        );
        assert_eq!(accepted.results[0].decision.as_ref(), "accept");
        assert_eq!(
            accepted.results[0].reason.as_ref(),
            "qa-qualified-filter-v3"
        );

        let mut reject_headers = filter_request.headers.into_vec();
        reject_headers.push(v3::Header {
            name: Box::from("x-qa-reject"),
            value: Box::from(b"1".as_slice()),
        });
        filter_request.headers = reject_headers.into_boxed_slice();
        let rejected = session.call_filter_wire(filter_request);
        assert_eq!(rejected.results.len(), 1);
        assert_eq!(
            rejected.results[0].upstream_id.as_ref(),
            "conformance-upstream"
        );
        assert_eq!(rejected.results[0].decision.as_ref(), "reject");
        assert_eq!(
            rejected.results[0].reason.as_ref(),
            "qa-qualified-filter-v3"
        );

        let mut shape_request = fixtures::sample_shape_request_v2(provider);
        shape_request.path = Box::from(path);
        shape_request.query = Some(Box::from("qa=keep%20spaces"));
        shape_request.body = Box::from(raw_body);
        shape_request.headers = Box::new([
            v2::Header {
                name: Box::from("content-type"),
                value: Box::from(b"application/json".as_slice()),
            },
            v2::Header {
                name: Box::from("x-qa-original"),
                value: Box::from(b"preserve-me".as_slice()),
            },
        ]);
        shape_request.upstream_identity.base_url = Some(Box::from("https://example.test"));
        let encoded = shape_request.encode();
        let assert_shape = || {
            let shaped = shape_dispatch
                .call_shape_scoped(&encoded, v2::ShapeRequest::decode)
                .expect("shape must dispatch while the filter role shares this runtime");
            assert_eq!(shaped.method.as_ref(), "POST");
            assert_eq!(
                shaped.url.as_ref(),
                format!("https://example.test{path}?qa=keep%20spaces")
            );
            assert_eq!(shaped.body.as_ref(), raw_body);
            assert_eq!(shaped.headers.len(), 3);
            for (header, (name, value)) in shaped.headers.iter().zip([
                ("content-type", b"application/json".as_slice()),
                ("x-qa-original", b"preserve-me".as_slice()),
                ("x-qa-shape", b"qualified-v2".as_slice()),
            ]) {
                assert_eq!(header.name.as_ref(), name);
                assert_eq!(header.value.as_ref(), value);
            }
        };
        assert_shape();

        let keep = HashSet::from([shape_key.clone()]);
        let evicted = runtime.retain_slots(&keep);
        assert_eq!(evicted, vec![session.slot_key().clone()]);
        assert!(runtime.get_slot(session.slot_key()).is_none());
        assert!(runtime.get_slot(&shape_key).is_some());
        assert_shape();
    }
}

#[test]
fn provider_fixtures_use_native_upstreams_and_no_credentials() {
    let openai = fixtures::sample_openai_responses_shape_request();
    assert_eq!(openai.path.as_ref(), "/v1/responses");
    assert_eq!(
        openai.body.as_ref(),
        br#"{"model":"gpt-4.1","input":"probe"}"#
    );
    assert!(matches!(openai.upstream, v2::Upstream::OpenaiDirect { .. }));
    let chat = fixtures::sample_openai_chat_completions_shape_request();
    assert_eq!(chat.path.as_ref(), "/v1/chat/completions");
    assert!(matches!(chat.upstream, v2::Upstream::OpenaiDirect { .. }));

    let gemini = fixtures::sample_gemini_generate_content_shape_request();
    assert_eq!(
        gemini.path.as_ref(),
        "/v1beta/models/gemini-2.5-flash:generateContent"
    );
    assert!(matches!(gemini.upstream, v2::Upstream::GeminiDirect { .. }));
    let stream = fixtures::sample_gemini_stream_generate_content_shape_request();
    assert_eq!(
        stream.path.as_ref(),
        "/v1beta/models/gemini-2.5-flash:streamGenerateContent"
    );
    let envelope = fixtures::sample_gemini_shape_envelope_request();
    assert_eq!(envelope.upstream.provider.as_ref(), "gemini");
    assert_eq!(envelope.upstream.credential_kind.as_ref(), "gemini_oauth");
    assert_eq!(
        envelope.upstream.gemini_oauth_profile.as_deref(),
        Some("gemini_cli")
    );
    assert!(!String::from_utf8_lossy(&envelope.envelope_body).contains("token"));

    let xai = fixtures::sample_shape_request_v2(ProviderFamily::Xai);
    assert_eq!(xai.upstream_identity.provider.as_ref(), "xai");
    assert_eq!(xai.path.as_ref(), "/v1/responses");
    assert_eq!(xai.body.as_ref(), br#"{"model":"grok-4","input":"probe"}"#);
    assert!(matches!(xai.upstream, v2::Upstream::OpenaiDirect { .. }));

    let muse = fixtures::sample_shape_request_v2(ProviderFamily::Muse);
    assert_eq!(muse.upstream_identity.provider.as_ref(), "muse");
    assert_eq!(muse.path.as_ref(), "/v1/responses");
    assert!(matches!(muse.upstream, v2::Upstream::OpenaiDirect { .. }));
}

#[test]
fn v3_filter_fixture_uses_provider_upstream_kind_and_service_tier() {
    for (provider, expected_kind) in [
        (ProviderFamily::Anthropic, "anthropic_api_key"),
        (ProviderFamily::Openai, "openai_api_key"),
        (ProviderFamily::Gemini, "gemini_api_key"),
        (ProviderFamily::Xai, "xai_api_key"),
        (ProviderFamily::Muse, "muse_api_key"),
    ] {
        let request = fixtures::sample_filter_request_v3(provider);
        assert_eq!(request.service_tier.as_deref(), Some("priority"));
        assert_eq!(request.candidates[0].kind.as_ref(), expected_kind);
    }
    let xai = fixtures::sample_filter_request_v3(ProviderFamily::Xai);
    assert_eq!(
        xai.native_pricing.provider,
        v3::NativeCachePricingProvider::Unknown
    );
    assert!(xai.native_pricing.rates.is_empty());
}

#[test]
fn v2_realtime_frame_fixture_uses_provider_native_identity_and_path() {
    for (provider, expected_path, expected_model) in [
        (ProviderFamily::Openai, "/v1/realtime", "gpt-realtime"),
        (
            ProviderFamily::Gemini,
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
            "gemini-live",
        ),
        (ProviderFamily::Xai, "/v1/realtime", "grok-4"),
        (
            ProviderFamily::Muse,
            "/v1/voice/realtime",
            "muse-realtime-voice",
        ),
    ] {
        let request = fixtures::sample_transform_realtime_frame_request_v2(provider);
        assert_eq!(request.request_path.as_ref(), expected_path);
        assert_eq!(request.canonical_model_id.as_ref(), expected_model);
        assert_eq!(
            request.upstream_identity.provider.as_ref(),
            provider.as_str()
        );
        assert_eq!(request.direction.as_ref(), "provider_to_client");
        assert_eq!(request.kind.as_ref(), "json");
    }
}

#[test]
fn frame_only_session_calls_each_typed_v2_result_variant() {
    for result in [
        cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Unchanged,
        cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Replace {
            kind: Box::from("text"),
            payload: Box::from(&b"replacement"[..]),
        },
        cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Drop,
    ] {
        let wasm = frame_module(&[ProviderFamily::Openai], &result, None, true);
        let decoded = ConformanceSuite::for_shape_provider(&wasm, ProviderFamily::Openai)
            .session()
            .call_transform_realtime_frame(fixtures::sample_transform_realtime_frame_request_v2(
                ProviderFamily::Openai,
            ));
        match (result, decoded) {
            (
                cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Unchanged,
                cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Unchanged,
            )
            | (
                cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Drop,
                cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Drop,
            ) => {}
            (
                cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Replace {
                    kind: expected_kind,
                    payload: expected_payload,
                },
                cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Replace { kind, payload },
            ) => {
                assert_eq!(kind, expected_kind);
                assert_eq!(payload, expected_payload);
            }
            (expected, actual) => {
                panic!("decoded unexpected frame result: {expected:?} vs {actual:?}")
            }
        }
    }
}

#[test]
fn frame_only_run_selects_each_qualified_provider_export() {
    let wasm = frame_module(
        &[
            ProviderFamily::Openai,
            ProviderFamily::Gemini,
            ProviderFamily::Xai,
            ProviderFamily::Muse,
        ],
        &cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Unchanged,
        None,
        true,
    );
    ConformanceSuite::for_shape_provider(&wasm, ProviderFamily::Openai).run();
    ConformanceSuite::for_shape_provider(&wasm, ProviderFamily::Gemini).run();
    ConformanceSuite::for_shape_provider(&wasm, ProviderFamily::Xai).run();
    ConformanceSuite::for_shape_provider(&wasm, ProviderFamily::Muse).run();
}

#[test]
fn frame_only_run_executes_frame_hook_after_admission_probe() {
    let request = fixtures::sample_transform_realtime_frame_request_v2(ProviderFamily::Openai);
    let request_len = rkyv::to_bytes::<RkyvError>(&request)
        .expect("encode conformance frame request")
        .len();
    let wasm = frame_module(
        &[ProviderFamily::Openai],
        &cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Unchanged,
        Some(request_len),
        true,
    );
    let suite = ConformanceSuite::for_shape_provider(&wasm, ProviderFamily::Openai);
    suite.assert_recognisable_by_current_host();
    let _session = suite.session();
    let panic = std::panic::catch_unwind(|| {
        suite.run();
    });
    assert!(
        panic.is_err(),
        "run must execute the post-admission frame call"
    );
}

#[test]
fn active_frame_provider_is_not_selected_for_absent_provider() {
    let wasm = frame_module(
        &[ProviderFamily::Openai],
        &cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Unchanged,
        None,
        true,
    );
    let panic = std::panic::catch_unwind(|| {
        ConformanceSuite::for_shape_provider(&wasm, ProviderFamily::Gemini).session();
    });
    assert!(
        panic.is_err(),
        "absent provider frame export must not be selected"
    );
}

#[test]
fn noop_frame_provider_is_not_selected_for_same_provider() {
    let wasm = frame_module(
        &[ProviderFamily::Openai],
        &cc_lb_plugin_wire::v2::TransformRealtimeFrameResult::Unchanged,
        None,
        false,
    );
    let panic = std::panic::catch_unwind(|| {
        ConformanceSuite::for_shape_provider(&wasm, ProviderFamily::Openai).session();
    });
    assert!(
        panic.is_err(),
        "noop provider frame export must not be selected"
    );
}

#[test]
fn v3_filter_fixture_round_trips_native_pricing_values() {
    let request = fixtures::sample_filter_request_v3(ProviderFamily::Openai);
    let bytes = rkyv::to_bytes::<rkyv::rancor::Error>(&request).expect("encode V3 fixture");
    let archived =
        rkyv::access::<cc_lb_plugin_wire::v3::ArchivedFilterRequest, rkyv::rancor::Error>(&bytes)
            .expect("access V3 fixture");
    let owned: cc_lb_plugin_wire::v3::FilterRequest =
        rkyv::deserialize::<cc_lb_plugin_wire::v3::FilterRequest, rkyv::rancor::Error>(archived)
            .expect("deserialize V3 fixture");
    assert_eq!(
        owned.native_pricing.provider,
        cc_lb_plugin_wire::v3::NativeCachePricingProvider::OpenAi
    );
    assert_eq!(owned.native_pricing.rates.len(), 4);
    assert_eq!(
        owned.native_pricing.rates[2].component,
        cc_lb_plugin_wire::v3::NativeCachePricingComponent::TotalWrite
    );
    assert_eq!(
        owned.native_pricing.rates[2].lifetime,
        Some(cc_lb_plugin_wire::v3::NativeCachePricingLifetime::ThirtyMinutes)
    );
    assert_eq!(
        owned.native_pricing.rates[2].status,
        cc_lb_plugin_wire::v3::NativeCachePricingStatus::Unknown
    );
    assert_eq!(
        owned.native_pricing.rates[0].micros_per_million,
        Some(2_000_000)
    );
}

#[test]
fn prelude_exports_provider_conformance_surface() {
    use crate::prelude::*;
    let provider = ProviderFamily::Openai;
    let _ = ConformanceSuite::for_shape_provider(&[], provider);
    let _ = sample_openai_responses_shape_request();
    let _ = sample_openai_chat_completions_transform_response_request();
    let _ = sample_gemini_generate_content_transform_sse_event_request();
    let _: ShapeRequestV2 = sample_shape_request_v2(ProviderFamily::Gemini);
    let _: TransformRealtimeFrameRequestV2 =
        sample_transform_realtime_frame_request_v2(ProviderFamily::Openai);
    let _: TransformRealtimeFrameResultV2 = TransformRealtimeFrameResultV2::Unchanged;
    let _: TransformResponseResultV2 = TransformResponseResultV2::Unchanged;
    let _: TransformSseEventResultV2 = TransformSseEventResultV2::Unchanged;
    let _: FilterRequestV4 = sample_filter_request_v4(ProviderFamily::Xai);
    let _: NativeCachePricingProviderV4 = NativeCachePricingProviderV4::Xai;
    let _: FilterRequestV5 = sample_filter_request_v5(ProviderFamily::Muse);
    let _: NativeCachePricingProviderV5 = NativeCachePricingProviderV5::Muse;
}

#[test]
fn v4_filter_fixture_uses_xai_native_pricing_provider_and_round_trips() {
    let xai = fixtures::sample_filter_request_v4(ProviderFamily::Xai);
    assert_eq!(xai.service_tier.as_deref(), Some("priority"));
    assert_eq!(xai.candidates[0].kind.as_ref(), "xai_api_key");
    let bytes = rkyv::to_bytes::<RkyvError>(&xai).expect("encode V4 fixture");
    let archived =
        rkyv::access::<v4::ArchivedFilterRequest, RkyvError>(&bytes).expect("access V4 fixture");
    let owned: v4::FilterRequest = rkyv::deserialize::<v4::FilterRequest, RkyvError>(archived)
        .expect("deserialize V4 fixture");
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
fn filter_fixtures_identify_muse_pricing_only_on_v5() {
    let v3_muse = fixtures::sample_filter_request_v3(ProviderFamily::Muse);
    assert_eq!(
        v3_muse.native_pricing.provider,
        v3::NativeCachePricingProvider::Unknown
    );
    let v4_muse = fixtures::sample_filter_request_v4(ProviderFamily::Muse);
    assert_eq!(
        v4_muse.native_pricing.provider,
        v4::NativeCachePricingProvider::Unknown
    );
    let v5_muse = fixtures::sample_filter_request_v5(ProviderFamily::Muse);
    let bytes = rkyv::to_bytes::<RkyvError>(&v5_muse).expect("encode V5 fixture");
    let owned =
        rkyv::from_bytes::<v5::FilterRequest, RkyvError>(&bytes).expect("decode V5 fixture");
    assert_eq!(owned.candidates[0].kind.as_ref(), "muse_api_key");
    assert_eq!(
        owned.native_pricing.provider,
        v5::NativeCachePricingProvider::Muse
    );
    assert_eq!(owned.native_pricing.rates.len(), 2);
}

#[test]
fn muse_filter_conformance_session_runs_on_every_supported_wire() {
    let response = v2::FilterResponse {
        results: Box::new([v2::PerCandidateReason {
            upstream_id: Box::from("conformance-upstream"),
            decision: Box::from("accept"),
            reason: Box::from("muse-ok"),
        }]),
    };
    let output = rkyv::to_bytes::<RkyvError>(&response).expect("encode filter response");
    let data: String = output.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let packed = cc_lb_plugin_wire::schema::pack_ret(16, output.len() as u32) as i64;
    for (version, fingerprint) in [
        (
            WireVersion::V3,
            <v3::FilterRequest as WireSchema>::FINGERPRINT,
        ),
        (
            WireVersion::V4,
            <v4::FilterRequest as WireSchema>::FINGERPRINT,
        ),
        (
            WireVersion::V5,
            <v5::FilterRequest as WireSchema>::FINGERPRINT,
        ),
    ] {
        let mut bytes = wat::parse_str(format!(
            "(module (memory (export \"memory\") 1) \
             (data (i32.const 16) \"{data}\") \
             (func (export \"cc_lb_alloc\") (param i32 i32) (result i32) i32.const 8192) \
             (func (export \"cc_lb_free\") (param i32 i32 i32)) \
             (func (export \"cc_lb_filter_muse\") (param i32 i32) (result i64) i64.const {packed}))"
        ))
        .expect("valid muse filter wat");
        let metadata = format!(
            r#"{{"name":"conformance-muse","version":"1.0.0","description":"conformance muse","usage":"conformance muse","hooks":{{"filter_muse":{{"wire_version":{},"description":"muse","usage":"muse","mode":"active"}}}}}}"#,
            version.as_u8()
        );
        custom_section(&mut bytes, "cc_lb.plugin.v2", metadata.as_bytes());
        custom_section(
            &mut bytes,
            &format!("cc_lb.schema.filter.{version}"),
            &fingerprint,
        );

        let suite = ConformanceSuite::for_filter_provider(&bytes, ProviderFamily::Muse);
        assert_eq!(
            suite.inspect().hook_versions.get(&HookKind::Filter),
            Some(&version)
        );
        suite.assert_recognisable_by_current_host();
        suite.run();
        if version == WireVersion::V5 {
            let decoded = suite
                .session()
                .call_filter_v5(fixtures::sample_filter_request_v5(ProviderFamily::Muse));
            assert_eq!(decoded.results[0].reason.as_ref(), "muse-ok");
        }
    }
}

#[test]
fn v4_filter_conformance_session_runs_and_calls_xai() {
    let response = v2::FilterResponse {
        results: Box::new([v2::PerCandidateReason {
            upstream_id: Box::from("conformance-upstream"),
            decision: Box::from("accept"),
            reason: Box::from("v4-ok"),
        }]),
    };
    let output = rkyv::to_bytes::<RkyvError>(&response).expect("encode filter response");
    let data: String = output.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let packed = cc_lb_plugin_wire::schema::pack_ret(16, output.len() as u32);
    let mut bytes = wat::parse_str(format!(
        "(module (memory (export \"memory\") 1) \
         (data (i32.const 16) \"{data}\") \
         (func (export \"cc_lb_alloc\") (param i32 i32) (result i32) i32.const 8192) \
         (func (export \"cc_lb_free\") (param i32 i32 i32)) \
         (func (export \"cc_lb_filter_xai\") (param i32 i32) (result i64) i64.const {}))",
        packed as i64
    ))
    .expect("valid v4 filter wat");
    let metadata = br#"{"name":"conformance-v4","version":"1.0.0","description":"conformance v4","usage":"conformance v4","hooks":{"filter_xai":{"wire_version":4,"description":"xai v4","usage":"xai v4","mode":"active"}}}"#;
    custom_section(&mut bytes, "cc_lb.plugin.v2", metadata);
    custom_section(
        &mut bytes,
        "cc_lb.schema.filter.v4",
        &<v4::FilterRequest as WireSchema>::FINGERPRINT,
    );

    let suite = ConformanceSuite::for_filter_provider(&bytes, ProviderFamily::Xai);
    let inspection = suite.inspect();
    assert_eq!(
        inspection.hook_versions.get(&HookKind::Filter),
        Some(&WireVersion::V4)
    );
    suite.assert_recognisable_by_current_host();
    suite.run();

    let session = suite.session();
    let decoded = session.call_filter_v4(fixtures::sample_filter_request_v4(ProviderFamily::Xai));
    assert_eq!(decoded.results.len(), 1);
    assert_eq!(decoded.results[0].reason.as_ref(), "v4-ok");
}
