use super::HandlerArgs;

#[test]
fn realtime_frame_handler_parses() {
    let args = syn::parse2::<HandlerArgs>(quote::quote!(
        transform_realtime_frame,
        provider = "openai",
        wire = 2,
        description = "OpenAI realtime frame",
        usage = "Test only"
    ))
    .expect("realtime frame handler parses");

    assert_eq!(args.kind, super::HandlerKind::TransformRealtimeFrame);
    assert_eq!(args.provider, super::ProviderFamily::Openai);
}

#[test]
fn filter_handler_accepts_wire_three_and_four() {
    let args = syn::parse2::<HandlerArgs>(quote::quote!(
        filter,
        provider = "openai",
        wire = 3,
        description = "OpenAI V3 filter",
        usage = "Test only"
    ))
    .expect("provider-qualified wire 3 filter parses");

    assert_eq!(args.provider, super::ProviderFamily::Openai);
    assert_eq!(args.wire_version, 3);
    assert_eq!(
        args.kind.dispatch_helper(args.wire_version, false),
        Some("run_filter_v3")
    );
    assert_eq!(
        args.kind.dispatch_helper(args.wire_version, true),
        Some("run_filter_v3_view")
    );

    let args_v4 = syn::parse2::<HandlerArgs>(quote::quote!(
        filter,
        provider = "xai",
        wire = 4,
        description = "xAI V4 filter",
        usage = "Test only"
    ))
    .expect("provider-qualified wire 4 filter parses");

    assert_eq!(args_v4.provider, super::ProviderFamily::Xai);
    assert_eq!(args_v4.wire_version, 4);
    assert_eq!(
        args_v4.kind.dispatch_helper(args_v4.wire_version, false),
        Some("run_filter_v4")
    );
    assert_eq!(
        args_v4.kind.dispatch_helper(args_v4.wire_version, true),
        Some("run_filter_v4_view")
    );
    assert!(
        args_v4
            .kind
            .fingerprint_type(4)
            .expect("V4 fingerprint type")
            .to_string()
            .contains("v4 :: FilterRequest")
    );
}

#[test]
fn filter_handler_accepts_wire_five() {
    let args = syn::parse2::<HandlerArgs>(quote::quote!(
        filter,
        provider = "muse",
        wire = 5,
        description = "Muse V5 filter",
        usage = "Test only"
    ))
    .expect("provider-qualified wire 5 filter parses");

    assert_eq!(args.provider, super::ProviderFamily::Muse);
    assert_eq!(args.wire_version, 5);
    assert_eq!(args.kind.dispatch_helper(5, false), Some("run_filter_v5"));
    assert_eq!(
        args.kind.dispatch_helper(5, true),
        Some("run_filter_v5_view")
    );
    assert!(
        args.kind
            .fingerprint_type(5)
            .expect("V5 fingerprint type")
            .to_string()
            .contains("v5 :: FilterRequest")
    );
}

#[test]
fn muse_non_filter_hooks_reject_filter_only_wire_versions() {
    for (kind, accepted) in [
        ("shape", &[2u8, 3][..]),
        ("transform_response", &[2][..]),
        ("transform_sse_event", &[2][..]),
        ("transform_realtime_frame", &[2][..]),
    ] {
        let kind = quote::format_ident!("{}", kind);
        for wire in 1u8..=6 {
            let result = syn::parse2::<HandlerArgs>(quote::quote!(
                #kind,
                provider = "muse",
                wire = #wire,
                description = "Muse hook",
                usage = "Test only"
            ));
            assert_eq!(result.is_ok(), accepted.contains(&wire), "{kind} {wire}");
        }
    }
}

#[test]
fn filter_handler_rejects_wire_one_two_and_six() {
    for wire in [1u8, 2, 6] {
        let result = syn::parse2::<HandlerArgs>(quote::quote!(
            filter,
            provider = "openai",
            wire = #wire,
            description = "Unsupported filter wire",
            usage = "Test only"
        ));
        assert!(result.is_err(), "filter wire {wire} must be rejected");
    }
}

#[test]
fn handler_requires_provider() {
    let result = syn::parse2::<HandlerArgs>(quote::quote!(
        filter,
        wire = 3,
        description = "Bare handler",
        usage = "Test only"
    ));
    let Err(error) = result else {
        panic!("bare handler without provider must be rejected")
    };
    assert!(error.to_string().contains("provider"));
}

#[test]
fn shape_envelope_gemini_requires_gemini_provider_and_wire_two() {
    let args = syn::parse2::<HandlerArgs>(quote::quote!(
        shape_envelope_gemini,
        provider = "gemini",
        wire = 2,
        description = "Gemini envelope",
        usage = "Test only"
    ))
    .expect("Gemini envelope handler parses");

    assert_eq!(args.kind, super::HandlerKind::ShapeEnvelopeGemini);
    assert_eq!(
        args.kind.export_name(args.provider),
        "cc_lb_shape_envelope_gemini"
    );
    assert_eq!(
        args.kind.metadata_key(args.provider),
        "shape_envelope_gemini"
    );
}

#[test]
fn shape_envelope_gemini_rejects_non_gemini_provider() {
    let result = syn::parse2::<HandlerArgs>(quote::quote!(
        shape_envelope_gemini,
        provider = "openai",
        wire = 2,
        description = "Wrong provider",
        usage = "Test only"
    ));
    assert!(result.is_err());
}

#[test]
fn provider_qualified_shape_handler_rejects_wire_one_and_accepts_wire_two() {
    let err = syn::parse2::<HandlerArgs>(quote::quote!(
        shape,
        provider = "openai",
        wire = 1,
        description = "OpenAI shape V1",
        usage = "Test only"
    ));
    assert!(err.is_err());

    let args = syn::parse2::<HandlerArgs>(quote::quote!(
        shape,
        provider = "openai",
        wire = 2,
        description = "OpenAI shape V2",
        usage = "Test only"
    ))
    .expect("provider-qualified wire 2 shape parses");
    assert_eq!(args.provider, super::ProviderFamily::Openai);
    assert_eq!(args.wire_version, 2);
}

#[test]
fn all_handler_exports_match_the_provider_contract() {
    use super::{HandlerKind, ProviderFamily};
    for kind in [
        HandlerKind::Filter,
        HandlerKind::Shape,
        HandlerKind::TransformResponse,
        HandlerKind::TransformSseEvent,
        HandlerKind::TransformRealtimeFrame,
    ] {
        for provider in [
            ProviderFamily::Anthropic,
            ProviderFamily::Openai,
            ProviderFamily::Gemini,
            ProviderFamily::Xai,
            ProviderFamily::Muse,
        ] {
            assert_eq!(
                kind.export_name(provider),
                format!("cc_lb_{}_{}", kind.wire_name(), provider.as_str())
            );
        }
    }
}

#[test]
fn unknown_provider_is_rejected() {
    let result = syn::parse2::<HandlerArgs>(quote::quote!(
        shape,
        provider = "other",
        wire = 2,
        description = "Unsupported provider",
        usage = "Test only"
    ));
    let Err(error) = result else {
        panic!("unknown provider must be rejected")
    };
    assert!(error.to_string().contains("anthropic"));
}
