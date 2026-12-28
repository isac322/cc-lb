use serde_json::json;

use super::*;
use Support::{Supported, Unknown, Unsupported};
use UpstreamKind::*;

#[test]
fn codex_matches_native_effort_and_modalities_without_inspecting_tools() {
    let row = json!({
        "slug": "coding-model", "supported_in_api": false, "visibility": "hide",
        "supported_reasoning_levels": [{"effort": "low"}, {"effort": "new-effort"}],
        "input_modalities": ["text"], "supports_reasoning_summary_parameter": false,
        "experimental_supported_tools": [], "supports_search_tool": false,
    });
    let catalog = Catalog::parse(OpenaiOauth, &json!({"models": [&row]})).unwrap();
    for (request, expected) in [
        (json!({"reasoning": {"effort": "new-effort"}}), Supported),
        (json!({"reasoning": {"effort": "high"}}), Unsupported),
        (json!({"reasoning": {"summary": "auto"}}), Unsupported),
        (
            json!({"input": [{"type": "message", "content": [{"type": "input_image"}]}]}),
            Unsupported,
        ),
        (
            json!({"tools": [{"type": "image_generation", "model": "another-model"}, {"type": "web_search"}]}),
            Supported,
        ),
        (
            json!({"input": [{"type": "image_generation_call"}]}),
            Supported,
        ),
    ] {
        assert_eq!(
            catalog.assess("coding-model", "/openai/v1/responses", Some(&request)),
            expected,
            "{request}"
        );
        assert_eq!(
            Catalog::assess_codex_entry(
                &row,
                "/openai/backend-api/codex/responses",
                Some(&request)
            ),
            expected,
            "{request}"
        );
    }
    assert_eq!(
        catalog.assess("coding-model", "/v1/images/generations", None),
        Unknown
    );
    assert_eq!(
        catalog.assess("unlisted-alias", "/v1/responses", None),
        Unknown
    );
}

#[test]
fn chat_and_compact_catalog_routing_matches_subscription_adapters() {
    let model = "coding-model";
    let row = json!({
        "slug": model,
        "supported_reasoning_levels": [{"effort": "low"}],
        "input_modalities": ["text"],
    });
    let oauth = Catalog::parse(OpenaiOauth, &json!({"models": [&row]})).unwrap();
    let api = Catalog::parse(OpenaiApiKey, &json!({"data": [{"id": model}]})).unwrap();
    for (operation, request, oauth_expected, api_expected) in [
        (
            "/v1/chat/completions",
            json!({"reasoning_effort": "high"}),
            Unsupported,
            Unknown,
        ),
        (
            "/openai/v1/chat/completions",
            json!({"messages": [{"role": "user", "content": [{"type": "image_url",
                "image_url": {"url": "https://example.org/image.png"}}]}]}),
            Unsupported,
            Unknown,
        ),
        (
            "/v1/chat/completions",
            json!({"messages": [{"role": "system", "content": [{"type": "image_url"},
                {"type": "text", "text": "The adapter only sends text for this role."}]}]}),
            Supported,
            Supported,
        ),
        (
            "/v1/responses/compact",
            json!({"reasoning": {"effort": "high"}}),
            Unsupported,
            Unknown,
        ),
        (
            "/openai/v1/responses/compact",
            json!({"input": [{"role": "user", "content": [{"type": "input_image"}]}]}),
            Unsupported,
            Unknown,
        ),
        (
            "/v1/responses/compact",
            json!({"input": "text"}),
            Supported,
            Supported,
        ),
    ] {
        assert_eq!(
            oauth.assess(model, operation, Some(&request)),
            oauth_expected,
            "{operation}: {request}"
        );
        assert_eq!(
            Catalog::assess_codex_entry(&row, operation, Some(&request)),
            oauth_expected,
            "{operation}: {request}"
        );
        assert_eq!(
            api.assess(model, operation, Some(&request)),
            api_expected,
            "{operation}: {request}"
        );
    }
}

#[test]
fn xai_acl_alias_matches_only_the_same_unambiguous_catalog_row() {
    let catalog = Catalog::parse(
        XaiApiKey,
        &json!({"data": [
            {"id": "first-model", "aliases": ["first-alias", "other-first-alias", "ambiguous"]},
            {"id": "second-model", "aliases": ["second-alias", "ambiguous"]}
        ]}),
    )
    .unwrap();
    assert!(catalog.same_model("first-model", "first-alias"));
    assert!(catalog.same_model("first-alias", "other-first-alias"));
    assert!(!catalog.same_model("first-alias", "second-alias"));
    assert!(!catalog.same_model("first-model", "ambiguous"));
    assert!(!catalog.same_model("ambiguous", "ambiguous"));
    assert!(!catalog.same_model("unlisted", "unlisted"));
}

#[test]
fn omitted_or_malformed_capabilities_and_partial_membership_are_unknown() {
    for row in [
        json!({"slug": "coding-model"}),
        json!({"slug": "coding-model", "supported_reasoning_levels": [{"effort": "low"}, {}]}),
        json!({"slug": "coding-model", "supported_reasoning_levels": ["low"]}),
    ] {
        let request = json!({"reasoning": {"effort": "high"}});
        let catalog =
            Catalog::parse(OpenaiOauth, &json!({"models": [&row], "has_more": true})).unwrap();
        assert_eq!(
            catalog.assess("coding-model", "/v1/responses", Some(&request)),
            Unknown
        );
        assert_eq!(
            Catalog::assess_codex_entry(&row, "/v1/responses", Some(&request)),
            Unknown
        );
        assert_eq!(
            catalog.assess("other-model", "/v1/responses", None),
            Unknown
        );
    }
    let catalog = Catalog::parse(
        OpenaiApiKey,
        &json!({"object": "list", "data": [
            {"id": "image-model", "object": "model", "owned_by": "provider"},
            {"id": "responses-model", "object": "model", "owned_by": "provider"}
        ]}),
    )
    .unwrap();
    assert_eq!(
        catalog.assess("image-model", "/v1/images/edits", None),
        Supported
    );
    assert_eq!(
        catalog.assess("absent-model", "/v1/images/edits", None),
        Unknown
    );
    let request = json!({"reasoning": {"effort": "high"}});
    assert_eq!(
        catalog.assess("responses-model", "/v1/responses", Some(&request)),
        Unknown
    );
    assert!(
        Catalog::parse(
            OpenaiApiKey,
            &json!({"error": {"type": "provider_error"}, "data": []})
        )
        .is_none()
    );
}

#[test]
fn anthropic_applies_specific_capabilities_to_the_requested_shape() {
    let catalog = Catalog::parse(AnthropicApiKey, &json!({"data": [{
        "id": "messages-model", "capabilities": {
            "image_input": {"supported": false}, "pdf_input": {"supported": false},
            "thinking": {"supported": false, "types": {"disabled": {"supported": true}, "adaptive": {"supported": false}}},
            "effort": {"supported": true, "low": {"supported": true}, "high": {"supported": false}},
            "structured_outputs": {"supported": false}, "batch": {"supported": false},
            "server_tools": {"web_search": {"supported": false}},
            "context_management": {"supported": true, "compact_20260112": {"supported": false}}
        }
    }, {"id": "removed-model", "lifecycle": "retired"}], "has_more": false})).unwrap();
    for (request, expected) in [
        (
            json!({"thinking": {"type": "disabled"}, "output_config": {"effort": "low"}}),
            Supported,
        ),
        (json!({"thinking": {"type": "adaptive"}}), Unsupported),
        (json!({"output_config": {"effort": "high"}}), Unsupported),
        (json!({"output_config": {"effort": "future"}}), Unknown),
        (
            json!({"messages": [{"content": [{"type": "image"}]}]}),
            Unsupported,
        ),
        (
            json!({"messages": [{"content": [{"type": "tool_result", "content": [{"type": "image"}]}]}]}),
            Unsupported,
        ),
        (
            json!({"messages": [{"content": [{"type": "document", "source": {"type": "base64", "media_type": "application/pdf"}}]}]}),
            Unsupported,
        ),
        (
            json!({"messages": [{"content": [{"type": "document", "source": {"type": "file", "file_id": "file_123"}}]}]}),
            Supported,
        ),
        (
            json!({"output_config": {"format": {"type": "json_schema"}}}),
            Unsupported,
        ),
        (
            json!({"tools": [{"name": "web_search_20250305"}]}),
            Supported,
        ),
        (
            json!({"tools": [{"name": "web_search", "type": "web_search_20250305"}]}),
            Unsupported,
        ),
        (
            json!({"context_management": {"edits": [{"type": "compact_20260112"}]}}),
            Unsupported,
        ),
    ] {
        assert_eq!(
            catalog.assess("messages-model", "/anthropic/v1/messages", Some(&request)),
            expected,
            "{request}"
        );
    }
    assert_eq!(
        catalog.assess("messages-model", "/v1/messages/batches", None),
        Unsupported
    );
    assert_eq!(
        catalog.assess("removed-model", "/v1/messages", None),
        Unsupported
    );
}

#[test]
fn gemini_uses_native_methods_and_code_assist_input_flags_separately() {
    let native = Catalog::parse(GeminiApiKey, &json!({"models": [
        {"name": "models/native-v1", "baseModelId": "native", "supportedGenerationMethods": ["generateContent", "countTokens"], "thinking": false},
        {"name": "models/embed", "supportedGenerationMethods": ["embedContent"]},
        {"name": "models/no-metadata"}
    ], "nextPageToken": "next"})).unwrap();
    assert_eq!(
        native.assess(
            "models/native-v1",
            "/gemini/v1beta/models/native-v1:streamGenerateContent",
            None
        ),
        Supported
    );
    assert_eq!(
        native.assess("native", "/v1/models/native:embedContent", None),
        Unsupported
    );
    assert_eq!(
        native.assess("embed", "/v1beta/models/embed:batchEmbedContents", None),
        Supported
    );
    assert_eq!(
        native.assess(
            "no-metadata",
            "/v1/models/no-metadata:generateContent",
            None
        ),
        Unknown
    );
    assert_eq!(
        native.assess("off-page", "/v1/models/off-page:generateContent", None),
        Unknown
    );
    let live = Catalog::parse(
        GeminiApiKey,
        &json!({"models": [
            {"name": "models/live", "supportedGenerationMethods": ["bidiGenerateContent"]}
        ]}),
    )
    .unwrap();
    for path in [
        "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
        "/ws/google.cloud.aiplatform.v1.LlmBidiService/BidiGenerateContent",
        "/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent",
    ] {
        assert_eq!(live.assess("live", path, None), Supported, "{path}");
        assert_eq!(native.assess("native", path, None), Unsupported, "{path}");
    }
    let thinking = json!({"generationConfig": {"thinkingConfig": {"thinkingBudget": -1}}});
    assert_eq!(
        native.assess(
            "native",
            "/v1/models/native:generateContent",
            Some(&thinking)
        ),
        Unsupported
    );
    let disabled = json!({"generationConfig": {"thinkingConfig": {"thinkingBudget": 0}}});
    assert_eq!(
        native.assess(
            "native",
            "/v1/models/native:generateContent",
            Some(&disabled)
        ),
        Supported
    );

    let code_assist = Catalog::parse(
        GeminiOauth,
        &json!({"models": {
        "models/assist": {"supportsImages": false, "vertexModelId": "private-alias"},
        "unknown": {"supportedGenerationMethods": ["unrelatedMethod"]}
    }, "imageGenerationModelIds": []}),
    )
    .unwrap();
    let image = json!({"contents": [{"parts": [{"inlineData": {"mimeType": "image/png"}}]}]});
    let path = "/v1/models/assist:generateContent";
    assert_eq!(
        code_assist.assess("assist", path, Some(&image)),
        Unsupported
    );
    assert_eq!(code_assist.assess("assist", path, None), Supported);
    assert_eq!(code_assist.assess("private-alias", path, None), Unknown);
    assert_eq!(code_assist.assess("unknown", path, Some(&image)), Unknown);
}

#[test]
fn xai_matches_official_aliases_and_explicit_feature_lists() {
    for shape in ["data", "models"] {
        let mut body = json!({});
        body[shape] = json!([
            {"id": "language-model", "aliases": ["latest", "language-alias"], "input_modalities": ["text"],
             "output_modalities": ["text"], "capabilities": {"reasoning_effort": ["high"], "default_reasoning_effort": "high"}},
            {"id": "image-model", "aliases": ["latest"], "input_modalities": ["text"], "output_modalities": ["image"]},
            {"id": "listed-only", "image_price": 123, "aliases": []}
        ]);
        let catalog = Catalog::parse(XaiApiKey, &body).unwrap();
        let request = json!({"reasoning_effort": "low"});
        assert_eq!(
            catalog.assess("language-alias", "/xai/v1/chat/completions", Some(&request)),
            Unsupported
        );
        assert_eq!(
            catalog.assess("latest", "/xai/v1/chat/completions", Some(&request)),
            Unknown
        );
        assert_eq!(
            catalog.assess("language-model", "/v1/images/generations", None),
            Unsupported
        );
        assert_eq!(
            catalog.assess("image-model", "/v1/images/generations", None),
            Supported
        );
        assert_eq!(
            catalog.assess("image-model", "/v1/images/edits", None),
            Unsupported
        );
        let tool = json!({"tools": [{"type": "image_generation"}]});
        assert_eq!(
            catalog.assess("language-alias", "/v1/responses", Some(&tool)),
            Supported
        );
        assert_eq!(
            catalog.assess("listed-only", "/v1/images/generations", None),
            Unknown
        );
    }
}

#[test]
fn persisted_catalog_keeps_only_typed_evidence() {
    let upstream = json!({"models": [{"slug": "coding-model", "description": "provider-only-filler",
        "supported_reasoning_levels": [{"effort": "low", "description": "do-not-store"}]
    }]});
    let parsed = Catalog::parse(OpenaiOauth, &upstream).unwrap();
    let encoded = serde_json::to_string(&parsed).unwrap();
    assert!(!encoded.contains("provider-only-filler"));
    assert!(!encoded.contains("do-not-store"));
    let decoded: Catalog = serde_json::from_str(&encoded).unwrap();
    let request = json!({"reasoning": {"effort": "high"}});
    assert_eq!(
        decoded.assess("coding-model", "/v1/responses", Some(&request)),
        Unsupported
    );
}

#[test]
fn muse_lists_ids_and_uses_client_modalities_only_as_evidence() {
    let modalities = |input: Value, output: Value| json!({"muse-code": {"modalities": {"input": input, "output": output}}});
    let body = json!({"object": "list", "data": [
        {"id": "text-only", "metadata": modalities(json!(["text"]), json!(["text"]))},
        {"id": "maker", "metadata": modalities(json!(["text", "image"]), json!(["image", "3d"]))},
        {"id": "listed"},
    ]});
    let image = json!({"input": [{"type": "message", "content": [{"type": "input_image"}]}]});
    let message = json!({"messages": [{"role": "user", "content": [{"type": "image"}]}]});
    for kind in [MuseApiKey, MuseOauth] {
        let catalog = Catalog::parse(kind, &body).unwrap();
        for (model, path, request, expected) in [
            ("text-only", "/muse/v1/responses", None, Supported),
            ("text-only", "/v1/responses", Some(&image), Unsupported),
            ("text-only", "/v1/messages", Some(&message), Unsupported),
            ("text-only", "/v1/images/generations", None, Unsupported),
            ("maker", "/v1/responses", Some(&image), Supported),
            ("maker", "/muse/v1/images/generations", None, Supported),
            ("maker", "/v1/3d/generation", None, Supported),
            ("listed", "/v1/responses", None, Supported),
            ("listed", "/v1/responses", Some(&image), Unknown),
            ("unlisted", "/v1/responses", None, Unknown),
        ] {
            assert_eq!(
                catalog.assess(model, path, request),
                expected,
                "{kind:?} {model} {path}"
            );
        }
    }
}
