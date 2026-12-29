//! Stage 4 — admin plugin upload UI on wasmtime ABI.
//!
//! Verifies `POST /admin/v1/plugins/wasm` against the wasmtime
//! `inspect_wasm` gate: happy path + the rejection cases it enforces
//! (missing required exports, schema mismatch, host import).

use crate::admin_test_common;

use admin_test_common::spawn_admin_server;
use axum::http::StatusCode;
use cc_lb_plugin_wire::schema::{HookKind, ProviderFamily, WireSchema, WireVersion};
use cc_lb_plugin_wire::v2::{
    FilterResponse, ShapeEnvelopeGeminiRequest, ShapeEnvelopeGeminiResponse, ShapeRequest,
    ShapeResponse, TransformResponseRequest, TransformSseEventRequest,
};
use cc_lb_plugin_wire::v3::FilterRequest;
use cc_lb_storage_api::PluginRegistryStore;
use http_body_util::BodyExt;
use tower::ServiceExt;

const BOUNDARY: &str = "ccLbWasmUploadBoundary";

fn multipart_body(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, value) in parts {
        body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(value);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

fn schema_section_bytes() -> Vec<u8> {
    <FilterRequest as WireSchema>::FINGERPRINT.to_vec()
}

fn schema_section_name() -> String {
    format!(
        "{}.{}",
        HookKind::Filter.section_prefix(),
        WireVersion::V3.as_str()
    )
}

fn append_custom_section(module: &mut Vec<u8>, name: &str, data: &[u8]) {
    let mut payload = Vec::new();
    encode_leb128(&mut payload, name.len() as u64);
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(data);
    module.push(0);
    encode_leb128(module, payload.len() as u64);
    module.extend_from_slice(&payload);
}

fn encode_leb128(buf: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        buf.push(byte);
        if value == 0 {
            break;
        }
    }
}

fn wat_with_sections(wat: &str, sections: &[(&str, &[u8])]) -> Vec<u8> {
    let mut module = wat::parse_str(wat).expect("valid wat");
    for (name, data) in sections {
        append_custom_section(&mut module, name, data);
    }
    module
}

fn minimal_filter_wat() -> String {
    let response = rkyv::to_bytes::<rkyv::rancor::Error>(&FilterResponse {
        results: Box::new([]),
    })
    .expect("encode response");
    let data = wat_data_bytes(&response);
    let len = response.len();
    let packed = ((4096u64) << 32) | (len as u64);
    format!(
        r#"
    (module
        (memory (export "memory") 1)
        (data (i32.const 4096) "{data}")
        (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 1024)
        (func (export "cc_lb_free") (param i32 i32 i32))
        (func (export "cc_lb_filter_anthropic") (param i32 i32) (result i64) i64.const {packed})
    )
    "#
    )
}

fn wat_data_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("\\{byte:02x}")).collect()
}

fn metadata(name: &str) -> String {
    metadata_with_version(name, "0.0.1")
}

fn metadata_with_version(name: &str, version: &str) -> String {
    format!(
        r#"{{"name":"{name}","version":"{version}","description":"test plugin","usage":"test usage","hooks":{{"filter_anthropic":{{"wire_version":3,"description":"filter hook","usage":"called by router","mode":"active"}}}}}}"#
    )
}

fn filter_wasm_valid() -> Vec<u8> {
    wat_with_sections(
        &minimal_filter_wat(),
        &[
            (&schema_section_name(), &schema_section_bytes()),
            ("cc_lb.plugin.v2", metadata("cache-aware-test").as_bytes()),
        ],
    )
}

fn filter_wasm_wrong_schema() -> Vec<u8> {
    wat_with_sections(
        &minimal_filter_wat(),
        &[
            (&schema_section_name(), &[0u8; 32]),
            ("cc_lb.plugin.v2", metadata("wrong-hash").as_bytes()),
        ],
    )
}

fn filter_wasm_missing_export() -> Vec<u8> {
    wat_with_sections(
        r#"
        (module
            (memory (export "memory") 1)
            (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 0)
            (func (export "cc_lb_filter_anthropic") (param i32 i32) (result i64) i64.const 0)
        )
        "#,
        &[
            (&schema_section_name(), &schema_section_bytes()),
            ("cc_lb.plugin.v2", metadata("missing-free").as_bytes()),
        ],
    )
}

fn filter_wasm_with_import() -> Vec<u8> {
    wat_with_sections(
        r#"
        (module
            (import "env" "host_log" (func (param i32 i32)))
            (memory (export "memory") 1)
            (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 0)
            (func (export "cc_lb_free") (param i32 i32 i32))
            (func (export "cc_lb_filter_anthropic") (param i32 i32) (result i64) i64.const 0)
        )
        "#,
        &[
            (&schema_section_name(), &schema_section_bytes()),
            ("cc_lb.plugin.v2", metadata("with-import").as_bytes()),
        ],
    )
}

fn plugin_wasm(name: &str, declared_hooks: &[(HookKind, &str)]) -> Vec<u8> {
    let response = rkyv::to_bytes::<rkyv::rancor::Error>(&FilterResponse {
        results: Box::new([]),
    })
    .expect("encode filter response");
    let response_data = wat_data_bytes(&response);
    let packed_response = ((4096u64) << 32) | response.len() as u64;
    let shape_response = rkyv::to_bytes::<rkyv::rancor::Error>(&ShapeResponse {
        url: Box::from("https://example.test/v1/messages"),
        method: Box::from("POST"),
        headers: Box::new([]),
        body: Box::new([]),
    })
    .expect("encode shape response");
    let shape_response_data = wat_data_bytes(&shape_response);
    let packed_shape_response = ((8192u64) << 32) | shape_response.len() as u64;
    let envelope_response = rkyv::to_bytes::<rkyv::rancor::Error>(&ShapeEnvelopeGeminiResponse {
        envelope_body: None,
        headers: None,
    })
    .expect("encode envelope response");
    let envelope_data = wat_data_bytes(&envelope_response);
    let packed_envelope = ((12288u64) << 32) | envelope_response.len() as u64;
    let hook_exports = declared_hooks
        .iter()
        .map(|(hook, _)| match hook {
            HookKind::Filter => format!(
                r#"(func (export "cc_lb_filter_anthropic") (param i32 i32) (result i64) i64.const {packed_response})"#
            ),
            HookKind::Shape => format!(
                r#"(func (export "cc_lb_shape_anthropic") (param i32 i32) (result i64) i64.const {packed_shape_response})"#
            ),
            HookKind::TransformResponse => {
                r#"(func (export "cc_lb_transform_response_anthropic") (param i32 i32) (result i64) i64.const 0)"#
                    .to_owned()
            }
            HookKind::TransformSseEvent => {
                r#"(func (export "cc_lb_transform_sse_event_anthropic") (param i32 i32) (result i64) i64.const 0)"#
                    .to_owned()
            }
            HookKind::ShapeEnvelopeGemini => format!(
                r#"(func (export "cc_lb_shape_envelope_gemini") (param i32 i32) (result i64) i64.const {packed_envelope})"#
            ),
            HookKind::TransformRealtimeFrame => {
                unreachable!("realtime frame hooks are tested in conformance/provider_exports")
            }
        })
        .collect::<String>();
    let wat = format!(
        r#"
        (module
            (memory (export "memory") 1)
            (data (i32.const 4096) "{response_data}")
            (data (i32.const 8192) "{shape_response_data}")
            (data (i32.const 12288) "{envelope_data}")
            (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 1024)
            (func (export "cc_lb_free") (param i32 i32 i32))
            {hook_exports}
        )
        "#
    );
    let mut wasm = wat::parse_str(wat).expect("valid wat");
    for (hook, _) in declared_hooks {
        let (version, fingerprint) = match hook {
            HookKind::Filter => (WireVersion::V3, <FilterRequest as WireSchema>::FINGERPRINT),
            HookKind::Shape => (WireVersion::V2, <ShapeRequest as WireSchema>::FINGERPRINT),
            HookKind::TransformResponse => (
                WireVersion::V2,
                <TransformResponseRequest as WireSchema>::FINGERPRINT,
            ),
            HookKind::TransformSseEvent => (
                WireVersion::V2,
                <TransformSseEventRequest as WireSchema>::FINGERPRINT,
            ),
            HookKind::ShapeEnvelopeGemini => (
                WireVersion::V2,
                <ShapeEnvelopeGeminiRequest as WireSchema>::FINGERPRINT,
            ),
            HookKind::TransformRealtimeFrame => {
                unreachable!("realtime frame hooks are tested in conformance/provider_exports")
            }
        };
        append_custom_section(
            &mut wasm,
            &format!("{}.{}", hook.section_prefix(), version.as_str()),
            &fingerprint,
        );
    }
    let hooks = declared_hooks
        .iter()
        .map(|(hook, mode)| {
            let wire_version = if matches!(hook, HookKind::Filter) {
                3
            } else {
                2
            };
            let key = hook
                .qualified_export_name(if matches!(hook, HookKind::ShapeEnvelopeGemini) {
                    ProviderFamily::Gemini
                } else {
                    ProviderFamily::Anthropic
                })
                .strip_prefix("cc_lb_")
                .expect("qualified prefix")
                .to_owned();
            let metadata = serde_json::json!({
                "wire_version": wire_version,
                "description": format!("{} hook", hook.as_str()),
                "usage": format!("call {}", hook.as_str()),
                "mode": mode,
            });
            (key, metadata)
        })
        .collect::<serde_json::Map<_, _>>();
    let metadata = serde_json::to_vec(&serde_json::json!({
        "name": name,
        "version": "0.0.1",
        "description": "multi-hook upload fixture",
        "usage": "test only",
        "hooks": hooks,
    }))
    .expect("serialize metadata");
    append_custom_section(&mut wasm, "cc_lb.plugin.v2", &metadata);
    wasm
}

#[tokio::test]
async fn happy_path_accepts_valid_filter_plugin() {
    use cc_lb_storage_api::{PluginRegistryStore, PluginSlotKind};
    use sha2::{Digest, Sha256};

    let server = spawn_admin_server().await;
    let wasm = filter_wasm_valid();
    let body = multipart_body(&[
        ("original_filename", b"cache-aware-test.wasm"),
        ("bytes", &wasm),
    ]);
    let (status, value) = upload(&server, body).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "expected 201 for valid filter upload; got {status} body={value}"
    );
    assert!(
        value["sha256_hex"].is_string(),
        "response missing sha256_hex"
    );
    assert_eq!(value["idempotent"], serde_json::json!(false));

    let sha256: [u8; 32] = Sha256::digest(&wasm).into();
    let entry = server
        .storage
        .get_registry_entry_by_sha(sha256)
        .await
        .expect("storage lookup OK")
        .expect("entry persisted");
    assert_eq!(entry.supported_slots, vec![PluginSlotKind::Router]);
}

#[tokio::test]
async fn rejects_missing_required_export() {
    let server = spawn_admin_server().await;
    let wasm = filter_wasm_missing_export();
    let body = multipart_body(&[
        ("original_filename", b"missing-free.wasm"),
        ("bytes", &wasm),
    ]);
    let (status, value) = upload(&server, body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let reason = value["reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("cc_lb_free") || value["error"] == "invalid_wasm",
        "unexpected rejection payload: {value}"
    );
}

fn filter_wasm(wat: &str, meta: &str) -> Vec<u8> {
    wat_with_sections(
        wat,
        &[
            (&schema_section_name(), &schema_section_bytes()),
            ("cc_lb.plugin.v2", meta.as_bytes()),
        ],
    )
}

fn filter_wat_with_body(body: &str) -> String {
    let valid = minimal_filter_wat();
    let hook = valid
        .find("(func (export \"cc_lb_filter_anthropic\")")
        .expect("hook export");
    format!(
        "{}(func (export \"cc_lb_filter_anthropic\") (param i32 i32) (result i64) {body}))",
        &valid[..hook]
    )
}

async fn assert_invalid_wasm(wasm: &[u8]) -> String {
    let server = spawn_admin_server().await;
    let body = multipart_body(&[("original_filename", b"faulty.wasm"), ("bytes", wasm)]);
    let (status, value) = upload(&server, body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["error"], "invalid_wasm", "{value}");
    value["reason"].as_str().expect("reason").to_owned()
}

#[tokio::test]
async fn trapping_plugin_is_rejected_as_invalid_wasm() {
    let wasm = filter_wasm(&filter_wat_with_body("unreachable"), &metadata("trap"));
    let reason = assert_invalid_wasm(&wasm).await;
    assert!(reason.contains("unreachable"), "{reason}");
}

#[tokio::test]
async fn uncompilable_plugin_is_rejected_as_invalid_wasm() {
    // wat does not type-check, so the bad body reaches Wasmtime.
    let wasm = filter_wasm(&filter_wat_with_body("i32.const 0"), &metadata("body"));
    let reason = assert_invalid_wasm(&wasm).await;
    assert!(reason.contains("compile"), "{reason}");
}

#[tokio::test]
async fn long_multibyte_reason_is_cut_at_a_character() {
    // A three-byte character straddles any byte limit at two of three offsets.
    for prefix in ["", "a", "aa"] {
        let hook = format!("{prefix}{}", "\u{ac00}".repeat(300));
        let meta = metadata("long").replace("filter_anthropic", &hook);
        let reason = assert_invalid_wasm(&filter_wasm(&minimal_filter_wat(), &meta)).await;
        assert!(
            (498..=500).contains(&reason.len()),
            "{} bytes",
            reason.len()
        );
    }
}

#[tokio::test]
async fn replacement_that_drops_an_attached_slot_is_refused() {
    use cc_lb_storage_api::{
        PluginChainEntryInput, PluginSlotKind, PrincipalCreate, PrincipalKind, PrincipalStore,
    };
    let server = spawn_admin_server().await;
    let shape = plugin_wasm("slot-guard", &[(HookKind::Shape, "active")]);
    let body = multipart_body(&[("original_filename", b"shape.wasm"), ("bytes", &shape)]);
    let (status, created) = upload(&server, body).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let entry = server
        .storage
        .get_registry_entry_by_name("slot-guard")
        .await
        .expect("lookup")
        .expect("entry");
    let principal = PrincipalStore::create(
        &*server.storage,
        PrincipalCreate {
            name: "slot-guard-user".to_owned(),
            kind: PrincipalKind::Machine,
            allowed_models: Vec::new(),
            allowed_upstreams: Vec::new(),
            default_limits: Vec::new(),
            cache_keepalive: None,
            openai_oauth_compat: None,
        },
        1,
    )
    .await
    .expect("principal");
    server
        .storage
        .insert_chain_entry(PluginChainEntryInput {
            principal_id: principal.id,
            slot: PluginSlotKind::Shape,
            order: 1000,
            wasm_registry_id: entry.id,
            config: serde_json::json!({}),
        })
        .await
        .expect("attach");

    let filter = filter_wasm_with_name_version("slot-guard", "9.0.0");
    let body = multipart_body(&[("original_filename", b"filter.wasm"), ("bytes", &filter)]);
    let (status, value) = upload(&server, body).await;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    assert_eq!(value["error"], "wasm_upload_conflict");
    assert_eq!(
        value["reason"],
        "cannot remove slot `shape`: principals still use this plugin there; upload a build that keeps it, or detach the plugin first"
    );
}

#[tokio::test]
async fn rejects_schema_hash_mismatch() {
    let server = spawn_admin_server().await;
    let wasm = filter_wasm_wrong_schema();
    let body = multipart_body(&[("original_filename", b"wrong-hash.wasm"), ("bytes", &wasm)]);
    let (status, value) = upload(&server, body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let reason = value["reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("hash mismatch"),
        "unexpected rejection payload: {value}"
    );
}

#[tokio::test]
async fn rejects_host_import_violation() {
    let server = spawn_admin_server().await;
    let wasm = filter_wasm_with_import();
    let body = multipart_body(&[("original_filename", b"with-import.wasm"), ("bytes", &wasm)]);
    let (status, value) = upload(&server, body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let reason = value["reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("import"),
        "unexpected rejection payload: {value}"
    );
}

fn filter_wasm_with_embedded_name(embedded_name: &str) -> Vec<u8> {
    filter_wasm_with_name_version(embedded_name, "0.0.1")
}

fn filter_wasm_with_name_version(name: &str, version: &str) -> Vec<u8> {
    wat_with_sections(
        &minimal_filter_wat(),
        &[
            (&schema_section_name(), &schema_section_bytes()),
            (
                "cc_lb.plugin.v2",
                metadata_with_version(name, version).as_bytes(),
            ),
        ],
    )
}

#[tokio::test]
async fn same_name_same_hash_upload_is_noop() {
    let server = spawn_admin_server().await;
    let wasm = filter_wasm_with_name_version("replaceable-filter", "1.0.0");
    let first = multipart_body(&[
        ("original_filename", b"replaceable-filter.wasm"),
        ("bytes", &wasm),
    ]);
    let (status, value) = upload(&server, first).await;
    assert_eq!(status, StatusCode::CREATED, "body={value}");

    let second = multipart_body(&[
        ("original_filename", b"replaceable-filter.wasm"),
        ("bytes", &wasm),
    ]);
    let (status, value) = upload(&server, second).await;
    assert_eq!(status, StatusCode::OK, "body={value}");
    assert_eq!(value["idempotent"], serde_json::json!(true));
    assert_eq!(value["action"], "noop");
}

#[tokio::test]
async fn higher_version_replaces_same_name_entry() {
    let server = spawn_admin_server().await;
    let first_wasm = filter_wasm_with_name_version("replaceable-filter", "1.0.0");
    let first = multipart_body(&[
        ("original_filename", b"replaceable-filter-v1.wasm"),
        ("bytes", &first_wasm),
    ]);
    let (status, first_value) = upload(&server, first).await;
    assert_eq!(status, StatusCode::CREATED, "body={first_value}");

    let second_wasm = filter_wasm_with_name_version("replaceable-filter", "2.0.0");
    let second = multipart_body(&[
        ("original_filename", b"replaceable-filter-v2.wasm"),
        ("bytes", &second_wasm),
    ]);
    let (status, value) = upload(&server, second).await;
    assert_eq!(status, StatusCode::OK, "body={value}");
    assert_eq!(value["id"], first_value["id"]);
    assert_eq!(value["version"], "2.0.0");
    assert_eq!(value["action"], "replaced");
}

#[tokio::test]
async fn same_version_different_hash_requires_confirmation_then_replaces() {
    let server = spawn_admin_server().await;
    let first_wasm = filter_wasm_with_name_version("replaceable-filter", "1.0.0");
    let first = multipart_body(&[
        ("original_filename", b"replaceable-filter-v1.wasm"),
        ("bytes", &first_wasm),
    ]);
    let (status, first_value) = upload(&server, first).await;
    assert_eq!(status, StatusCode::CREATED, "body={first_value}");

    let mut second_wasm = filter_wasm_with_name_version("replaceable-filter", "1.0.0");
    append_custom_section(&mut second_wasm, "cc_lb.test.rebuild", b"1");
    let blocked = multipart_body(&[
        ("original_filename", b"replaceable-filter-rebuilt.wasm"),
        ("bytes", &second_wasm),
    ]);
    let (status, blocked_value) = upload(&server, blocked).await;
    assert_eq!(status, StatusCode::CONFLICT, "body={blocked_value}");
    assert_eq!(blocked_value["error"], "replacement_confirmation_required");

    let replace_registry_id = blocked_value["replace_registry_id"]
        .as_str()
        .expect("replace id string");
    let expected_revision = blocked_value["expected_revision"].to_string();
    let confirmed = multipart_body(&[
        ("original_filename", b"replaceable-filter-rebuilt.wasm"),
        ("confirm_replacement", b"true"),
        ("replace_registry_id", replace_registry_id.as_bytes()),
        ("expected_revision", expected_revision.as_bytes()),
        ("bytes", &second_wasm),
    ]);
    let (status, value) = upload(&server, confirmed).await;
    assert_eq!(status, StatusCode::OK, "body={value}");
    assert_eq!(value["id"], first_value["id"]);
    assert_eq!(value["action"], "replaced");
}

#[tokio::test]
async fn confirmed_replacement_with_stale_revision_is_a_conflict() {
    let server = spawn_admin_server().await;
    let first_wasm = filter_wasm_with_name_version("stale-filter", "1.0.0");
    let first = multipart_body(&[("original_filename", b"stale.wasm"), ("bytes", &first_wasm)]);
    let (status, created) = upload(&server, first).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let before = server
        .storage
        .get_registry_entry_by_name("stale-filter")
        .await
        .expect("lookup")
        .expect("entry");
    // A label edit moves the revision between the prompt and the confirmation.
    let current = server
        .storage
        .update_registry_label(before.id, before.revision, Some("edited".to_owned()))
        .await
        .expect("label update");

    let mut rebuilt = first_wasm;
    append_custom_section(&mut rebuilt, "cc_lb.test.rebuild", b"1");
    let confirmed = multipart_body(&[
        ("original_filename", b"stale.wasm"),
        ("confirm_replacement", b"true"),
        ("replace_registry_id", before.id.to_string().as_bytes()),
        ("expected_revision", before.revision.to_string().as_bytes()),
        ("bytes", &rebuilt),
    ]);
    let (status, value) = upload(&server, confirmed).await;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    assert_eq!(
        value,
        serde_json::json!({
            "error": "replacement_confirmation_mismatch",
            "reason": "the plugin changed since this replacement was prepared; review the current version and upload again",
        })
    );
    let after = server
        .storage
        .get_registry_entry_by_id(before.id)
        .await
        .expect("lookup")
        .expect("entry");
    assert_eq!(
        (after.sha256, after.revision),
        (before.sha256, current.revision)
    );
}

#[tokio::test]
async fn accepts_upload_with_only_bytes_and_filename() {
    let server = spawn_admin_server().await;
    let wasm = filter_wasm_with_embedded_name("subscription-launderer");
    let body = multipart_body(&[
        (
            "original_filename",
            b"cc_lb_plugin_subscription_launderer.wasm",
        ),
        ("bytes", &wasm),
    ]);
    let (status, value) = upload(&server, body).await;
    assert_eq!(status, StatusCode::CREATED, "body={value}");
    assert_eq!(value["action"], "created");
    assert_eq!(
        value["original_filename"],
        "cc_lb_plugin_subscription_launderer.wasm"
    );
}

#[tokio::test]
async fn rejects_when_metadata_section_absent() {
    let server = spawn_admin_server().await;
    let wasm = wat_with_sections(
        &minimal_filter_wat(),
        &[(&schema_section_name(), &schema_section_bytes())],
    );
    let body = multipart_body(&[("original_filename", b"no-metadata.wasm"), ("bytes", &wasm)]);
    let (status, value) = upload(&server, body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body={value}");
}

#[tokio::test]
async fn registers_all_supported_slots_for_multi_hook_upload() {
    use cc_lb_storage_api::{PluginRegistryStore, PluginSlotKind};

    // Given: one artifact declaring valid Filter and Shape-owned hooks.
    let server = spawn_admin_server().await;
    let wasm = plugin_wasm(
        "multi-slot",
        &[
            (HookKind::Filter, "active"),
            (HookKind::Shape, "active"),
            (HookKind::TransformResponse, "noop"),
            (HookKind::TransformSseEvent, "noop"),
        ],
    );
    let body = multipart_body(&[("original_filename", b"multi-slot.wasm"), ("bytes", &wasm)]);

    // When: the artifact is uploaded.
    let (status, value) = upload(&server, body).await;

    // Then: both derived runtime slots are persisted on the registry entry.
    assert_eq!(status, StatusCode::CREATED, "body={value}");
    let entry = server
        .storage
        .get_registry_entry_by_name("multi-slot")
        .await
        .expect("storage lookup succeeds")
        .expect("entry persisted");
    assert_eq!(
        entry.supported_slots,
        vec![PluginSlotKind::Router, PluginSlotKind::Shape]
    );
}

#[tokio::test]
async fn rejects_incomplete_shape() {
    // Given: shape_envelope_gemini is declared without its required shape_gemini owner.
    let server = spawn_admin_server().await;
    let wasm = plugin_wasm(
        "incomplete-shape",
        &[(HookKind::ShapeEnvelopeGemini, "active")],
    );
    let body = multipart_body(&[
        ("original_filename", b"incomplete-shape.wasm"),
        ("bytes", &wasm),
    ]);

    // When: upload runs the runtime's agnostic contract inspection.
    let (status, value) = upload(&server, body).await;

    // Then: the incomplete Gemini envelope contract is rejected at upload time.
    assert_eq!(status, StatusCode::BAD_REQUEST, "body={value}");
    assert_eq!(value["error"], "invalid_wasm");
    assert!(
        value["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("shape")),
        "body={value}"
    );
}

#[tokio::test]
async fn rate_limits_uploads_via_shared_audit_store() {
    // The `upload` helper builds a fresh router (and therefore a fresh
    // in-memory limiter) per call, so only the shared audit store can
    // accumulate across these requests — this exercises the storage-backed
    // path that keeps replicas under the 10/60s cap.
    let server = spawn_admin_server().await;
    for attempt in 0..10 {
        let name = format!("rate-limited-plugin-{attempt}");
        let wasm = wat_with_sections(
            &minimal_filter_wat(),
            &[
                (&schema_section_name(), &schema_section_bytes()),
                ("cc_lb.plugin.v2", metadata(&name).as_bytes()),
            ],
        );
        let filename = format!("{name}.wasm");
        let body = multipart_body(&[("original_filename", filename.as_bytes()), ("bytes", &wasm)]);
        let (status, value) = upload(&server, body).await;
        assert!(
            status.is_success(),
            "attempt {attempt} expected success; got {status} body={value}"
        );
    }
    let wasm = wat_with_sections(
        &minimal_filter_wat(),
        &[
            (&schema_section_name(), &schema_section_bytes()),
            (
                "cc_lb.plugin.v2",
                metadata("rate-limited-plugin-final").as_bytes(),
            ),
        ],
    );
    let body = multipart_body(&[
        ("original_filename", b"rate-limited-plugin-final.wasm"),
        ("bytes", &wasm),
    ]);
    let (status, value) = upload(&server, body).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "body={value}");
    assert_eq!(value["error"], "rate_limited");
}

#[tokio::test]
async fn upload_overwrites_corrupt_disk_cache_atomically() {
    use axum::body::Body;
    use axum::http::{Method, Request, header};
    use sha2::{Digest, Sha256};
    use std::sync::Arc;
    use tower::ServiceExt as _;

    let server = spawn_admin_server().await;
    let wasm = filter_wasm_valid();
    let sha256_hex = hex::encode(Sha256::digest(&wasm));
    let cache_dir = server
        ._dir
        .path()
        .join("plugins")
        .join("wasm")
        .join("cache");
    let tmp_dir = cache_dir.join(".tmp");
    std::fs::create_dir_all(&tmp_dir).expect("create cache dir");
    let cache_path = cache_dir.join(format!("{sha256_hex}.wasm"));
    std::fs::write(&cache_path, b"corrupted pre-existing cache bytes")
        .expect("seed corrupt cache file");

    let mut state = build_admin_state(&server).await;
    let mut config = (*state.config).clone();
    config.runtime.data_dir = Some(server._dir.path().to_path_buf());
    state.config = Arc::new(config);
    let body = multipart_body(&[
        ("original_filename", b"atomic-overwrite.wasm"),
        ("bytes", &wasm),
    ]);
    let response = cc_lb_admin::router(state)
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/admin/v1/plugins/wasm")
                .header(header::AUTHORIZATION, "Bearer test-token")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={BOUNDARY}"),
                )
                .body(Body::from(body))
                .expect("request builds"),
        )
        .await
        .expect("admin request succeeds");
    assert_eq!(response.status(), StatusCode::CREATED);
    assert_eq!(
        std::fs::read(&cache_path).expect("read healed cache file"),
        wasm,
        "upload materialize_cache must atomically replace corrupt cache file"
    );
    let remaining_tmp = std::fs::read_dir(&tmp_dir).expect("read tmp dir").count();
    assert_eq!(
        remaining_tmp, 0,
        "no leftover .tmp files after atomic rename"
    );
}

// === server hookup that bypasses the private AdminClient internals ===

async fn upload(
    server: &admin_test_common::SpawnedAdminServer,
    body: Vec<u8>,
) -> (StatusCode, serde_json::Value) {
    use axum::body::Body;
    use axum::http::{Method, Request, header};

    let state = build_admin_state(server).await;
    let router = cc_lb_admin::router(state);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/admin/v1/plugins/wasm")
        .header(header::AUTHORIZATION, "Bearer test-token")
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={BOUNDARY}"),
        )
        .body(Body::from(body))
        .expect("request builds");
    let response = router
        .oneshot(request)
        .await
        .expect("admin request succeeds");
    let status = response.status();
    let bytes = response
        .into_body()
        .collect()
        .await
        .expect("body collects")
        .to_bytes();
    let value = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("response is json")
    };
    (status, value)
}

async fn build_admin_state(
    server: &admin_test_common::SpawnedAdminServer,
) -> cc_lb_admin::AdminState {
    use std::sync::Arc;
    cc_lb_admin::AdminState {
        config_path: None,
        build: admin_test_common::test_build_info(),
        startup_config_overrides: Default::default(),
        storage: Some(server.storage.clone()),
        key_store: Some(admin_test_common::key_store(server.storage.clone())),
        aead: Arc::new(cc_lb_aead::AeadService::from_master_key([0; 32])),
        lifecycle: None,
        lazy_refresher: None,
        runtime: None,
        data_dir: Some(server._dir.path().to_path_buf()),
        warmup_dialect_dispatcher: None,
        warmup_window_verifier: None,
        limit_reset_usage_refresh: None,
        dynamic_view: admin_test_common::dynamic_view_holder(&cc_lb_config::Config::default()),
        dynamic_view_rebinder: None,
        config: Arc::new(admin_test_common::with_default_admin_profile(
            cc_lb_config::Config::default(),
        )),
        scheduler: None,
        admin_auth: crate::admin_test_common::static_token_auth("test-token"),
        start_time: std::time::Instant::now(),
        event_bus: None,
        storage_tail: cc_lb_admin::events::storage_tail_channel(),
        clock: Arc::new(cc_lb_clock::SystemClock),
        anthropic_org_api: cc_lb_control::anthropic_api_key::AnthropicOrgApi::production()
            .expect("production Anthropic origin parses"),
        post_commit_tracker: Default::default(),
    }
}
