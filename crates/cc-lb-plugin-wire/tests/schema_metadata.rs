use cc_lb_plugin_wire::{HookKind, WireVersion, schema};

#[test]
fn root_schema_exports_describe_supported_hooks() {
    assert_eq!(WireVersion::V2.as_u8(), 2);
    assert_eq!(WireVersion::V3.as_u8(), 3);
    assert_eq!(WireVersion::V4.as_u8(), 4);
    assert_eq!(WireVersion::V5.as_u8(), 5);
    assert_eq!(WireVersion::from_u8(1), None);
    assert_eq!(WireVersion::from_u8(2), Some(WireVersion::V2));
    assert_eq!(WireVersion::from_u8(3), Some(WireVersion::V3));
    assert_eq!(WireVersion::from_u8(4), Some(WireVersion::V4));
    assert_eq!(WireVersion::from_u8(5), Some(WireVersion::V5));
    assert_eq!(WireVersion::from_u8(6), None);
    assert_eq!(WireVersion::V2.as_str(), "v2");
    assert_eq!(WireVersion::V3.as_str(), "v3");
    assert_eq!(WireVersion::V4.as_str(), "v4");
    assert_eq!(WireVersion::V5.as_str(), "v5");

    assert_eq!(HookKind::Filter.as_str(), "filter");
    assert_eq!(
        HookKind::Filter.qualified_export_name(schema::ProviderFamily::Openai),
        "cc_lb_filter_openai"
    );
    assert_eq!(HookKind::Filter.section_prefix(), "cc_lb.schema.filter");
    assert_eq!(HookKind::parse("shape"), Some(HookKind::Shape));
    assert_eq!(
        HookKind::parse_entrypoint("shape_openai"),
        Some((HookKind::Shape, schema::ProviderFamily::Openai))
    );
    assert_eq!(HookKind::parse_entrypoint("filter"), None);
    assert_eq!(HookKind::parse_entrypoint("shape"), None);
    assert_eq!(
        HookKind::parse_entrypoint("shape_envelope_gemini_openai"),
        None
    );
    assert_eq!(
        HookKind::TransformResponse.section_prefix(),
        "cc_lb.schema.transform_response"
    );
    assert_eq!(
        HookKind::parse("transform_sse_event"),
        Some(HookKind::TransformSseEvent)
    );
    assert!(!schema::host_supports(
        HookKind::TransformResponse,
        WireVersion::V3
    ));
    assert!(schema::host_supports(
        HookKind::TransformResponse,
        WireVersion::V2
    ));
    assert!(schema::host_supports(
        HookKind::TransformSseEvent,
        WireVersion::V2
    ));
    assert!(!schema::host_supports(HookKind::Filter, WireVersion::V2));
    assert!(schema::host_supports(HookKind::Filter, WireVersion::V3));
    assert!(schema::host_supports(HookKind::Filter, WireVersion::V4));
    assert!(schema::host_supports(HookKind::Shape, WireVersion::V2));
    assert!(schema::host_supports(HookKind::Shape, WireVersion::V3));
    assert!(!schema::host_supports(HookKind::Shape, WireVersion::V4));
    assert!(!schema::host_supports(
        HookKind::TransformResponse,
        WireVersion::V4
    ));
    assert!(!schema::host_supports(
        HookKind::TransformSseEvent,
        WireVersion::V4
    ));
    assert!(!schema::host_supports(
        HookKind::TransformRealtimeFrame,
        WireVersion::V4
    ));
    assert!(!schema::host_supports(
        HookKind::ShapeEnvelopeGemini,
        WireVersion::V4
    ));
    assert_eq!(
        HookKind::parse_entrypoint("shape_envelope_gemini"),
        Some((
            HookKind::ShapeEnvelopeGemini,
            schema::ProviderFamily::Gemini
        ))
    );
}

#[test]
fn realtime_frame_contract_is_provider_qualified_and_v2_only() {
    assert_eq!(
        HookKind::TransformRealtimeFrame.qualified_export_name(schema::ProviderFamily::Openai),
        "cc_lb_transform_realtime_frame_openai"
    );
    assert_eq!(
        HookKind::parse_entrypoint("transform_realtime_frame_gemini"),
        Some((
            HookKind::TransformRealtimeFrame,
            schema::ProviderFamily::Gemini
        ))
    );
    assert!(schema::host_supports(
        HookKind::TransformRealtimeFrame,
        WireVersion::V2
    ));
    assert!(!schema::host_supports(
        HookKind::TransformRealtimeFrame,
        WireVersion::V3
    ));
}

#[cfg(feature = "std")]
#[test]
fn plugin_metadata_parse_validates_required_fields() {
    use cc_lb_plugin_wire::{MetadataError, PluginMetadata};

    let metadata = PluginMetadata::parse(
        br#"{
            "name":"cache-aware",
            "version":"0.1.0",
            "description":"Routes requests by cache state.",
            "usage":"Attach to filter chains.",
            "hooks":{
                "filter_anthropic":{
                    "wire_version":3,
                    "description":"Filters upstream candidates.",
                    "usage":"Return accept/reject reasons.",
                    "mode":"active"
                },
                "transform_response_anthropic":{
                    "wire_version":2,
                    "description":"Transforms buffered responses.",
                    "usage":"Return unchanged or replacement response parts.",
                    "mode":"noop"
                },
                "transform_sse_event_anthropic":{
                    "wire_version":2,
                    "description":"Transforms one SSE event.",
                    "usage":"Return unchanged, replacement events, or drop.",
                    "mode":"noop"
                }
            }
        }"#,
    )
    .expect("valid metadata parses");

    assert_eq!(metadata.name, "cache-aware");
    assert_eq!(metadata.hooks["filter_anthropic"].wire_version, 3);
    assert_eq!(
        metadata.hooks["transform_response_anthropic"].wire_version,
        2
    );
    assert_eq!(
        metadata.hooks["transform_sse_event_anthropic"].wire_version,
        2
    );

    let bare_err = PluginMetadata::parse(
        br#"{
            "name":"cache-aware",
            "version":"0.1.0",
            "description":"Routes requests by cache state.",
            "usage":"Attach to filter chains.",
            "hooks":{
                "filter":{
                    "wire_version":3,
                    "description":"Bare key.",
                    "usage":"Should fail.",
                    "mode":"active"
                }
            }
        }"#,
    )
    .expect_err("bare hook key is rejected");
    assert!(matches!(bare_err, MetadataError::UnknownHook(hook) if hook == "filter"));

    let error = PluginMetadata::parse(
        br#"{
            "name":"cache-aware",
            "version":"0.1.0",
            "description":"Routes requests by cache state.",
            "usage":"Attach to filter chains.",
            "hooks":{
                "sign":{
                    "wire_version":2,
                    "description":"Invalid hook.",
                    "usage":"Should fail.",
                    "mode":"active"
                }
            }
        }"#,
    )
    .expect_err("unknown hook is rejected");

    match error {
        MetadataError::UnknownHook(hook) => assert_eq!(hook, "sign"),
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn provider_entrypoints_cover_every_hook_without_changing_wire_sections() {
    for hook in HookKind::ALL {
        if *hook == HookKind::ShapeEnvelopeGemini {
            assert_eq!(
                HookKind::parse_entrypoint(hook.as_str()),
                Some((*hook, schema::ProviderFamily::Gemini))
            );
            assert_eq!(
                hook.qualified_export_name(schema::ProviderFamily::Gemini),
                "cc_lb_shape_envelope_gemini"
            );
            continue;
        }
        assert_eq!(HookKind::parse_entrypoint(hook.as_str()), None);
        for provider in [
            schema::ProviderFamily::Anthropic,
            schema::ProviderFamily::Openai,
            schema::ProviderFamily::Gemini,
            schema::ProviderFamily::Xai,
            schema::ProviderFamily::Muse,
        ] {
            let key = format!("{}_{}", hook.as_str(), provider.as_str());
            assert_eq!(HookKind::parse_entrypoint(&key), Some((*hook, provider)));
            assert_eq!(
                hook.qualified_export_name(provider),
                format!("cc_lb_{}_{}", hook.as_str(), provider.as_str())
            );
        }
    }
    for invalid in [
        "filter",
        "shape",
        "shape_envelope_gemini_openai",
        "shape_envelope_gemini_xai",
        "shape_envelope_gemini_muse",
        "shape_unknown",
        "shape_openai_extra",
        "filter_OpenAI",
        "transform_response_",
        "cc_lb_shape_openai",
    ] {
        assert_eq!(HookKind::parse_entrypoint(invalid), None, "{invalid}");
    }
}

#[cfg(feature = "std")]
#[test]
fn plugin_metadata_accepts_qualified_hook_keys() {
    use cc_lb_plugin_wire::PluginMetadata;

    let metadata = PluginMetadata::parse(
        br#"{
            "name":"provider-aware",
            "version":"0.1.0",
            "description":"Provider-aware test plugin.",
            "usage":"Testing only.",
            "hooks":{
                "filter_anthropic":{
                    "wire_version":3,
                    "description":"Anthropic filter.",
                    "usage":"Testing only.",
                    "mode":"active"
                },
                "shape_openai":{
                    "wire_version":2,
                    "description":"Shapes OpenAI requests.",
                    "usage":"Testing only.",
                    "mode":"active"
                },
                "transform_sse_event_gemini":{
                    "wire_version":2,
                    "description":"Transforms Gemini SSE events.",
                    "usage":"Testing only.",
                    "mode":"active"
                }
            }
        }"#,
    )
    .expect("qualified metadata keys parse");

    assert!(metadata.hooks.contains_key("filter_anthropic"));
    assert!(metadata.hooks.contains_key("shape_openai"));
    assert!(metadata.hooks.contains_key("transform_sse_event_gemini"));
    let round_trip = serde_json::to_vec(&metadata).expect("metadata serializes");
    assert_eq!(
        PluginMetadata::parse(&round_trip).expect("metadata reparses"),
        metadata
    );
}

#[cfg(feature = "std")]
#[test]
fn plugin_metadata_rejects_unknown_provider_keys() {
    let error = cc_lb_plugin_wire::PluginMetadata::parse(
        br#"{"name":"x","version":"1","description":"Test","usage":"Test","hooks":{"shape_unknown":{"wire_version":2,"description":"Test","usage":"Test","mode":"active"}}}"#,
    )
    .expect_err("unknown provider is rejected");
    assert!(matches!(
        error,
        cc_lb_plugin_wire::MetadataError::UnknownHook(name) if name == "shape_unknown"
    ));
}

#[test]
fn author_documentation_matches_host_supported_wire_versions() {
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};

    let mut matrix = String::from("| Hook | Host-supported wire versions |\n| --- | --- |\n");
    for hook in HookKind::ALL {
        write!(&mut matrix, "| `{hook}` | ").unwrap();
        for (index, version) in schema::host_supported_versions(*hook).iter().enumerate() {
            if index > 0 {
                matrix.push_str(", ");
            }
            write!(&mut matrix, "`{version}`").unwrap();
        }
        matrix.push_str(" |\n");
    }

    let assert_matrix = |path: PathBuf| {
        let document = std::fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
        assert!(
            document
                .split("\n\n")
                .any(|block| block.trim_end_matches('\n') == matrix.trim_end_matches('\n')),
            "{} must contain this exact standalone version matrix:\n{matrix}",
            path.display(),
        );
    };

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert_matrix(manifest_dir.join("README.md"));

    // Published crates contain the README, but not the repository's docs/site.
    // Runtime reads keep package builds independent of files outside the crate.
    if manifest_dir.ends_with("crates/cc-lb-plugin-wire") {
        let repository_root = manifest_dir.parent().unwrap().parent().unwrap();
        for relative_path in [
            "docs/plugin-author-guide.md",
            "site/src/content/docs/reference/source/plugin-author-guide.md",
            "site/src/content/docs/plugins/author-guide.md",
        ] {
            assert_matrix(repository_root.join(relative_path));
        }
    }
}
