//! Load-time wasm inspection — metadata + fingerprint validation gate.
//!
//! The host walks raw `.wasm` bytes with `wasmparser` to enforce three
//! invariants before the module ever sees the wasmtime engine:
//!
//! 1. **Imports allow-list.** Stage 1 still disallows _every_ host
//!    import. The only legal direction of communication is host → guest
//!    via the declared exports.
//! 2. **Required exports per declared hook.** Every module requires
//!    `memory`, `cc_lb_alloc`, `cc_lb_free`. On top of that each hook
//!    listed in `cc_lb.plugin.v2` requires its matching provider-qualified export.
//!    Signature validation of `cc_lb_alloc` and the hook export is
//!    deferred to call time via `instance.get_typed_func`.
//! 3. **Schema fingerprints.** Each declared hook ships a
//!    `cc_lb.schema.<hook>.v<N>` custom section holding the 32-byte
//!    [`cc_lb_plugin_wire::WireSchema::FINGERPRINT`] for the matching
//!    host wire type.
//!
//! `wasmtime::Module::custom_sections` does NOT round-trip through
//! `precompile_module → Module::deserialize`, so this inspection runs
//! against the raw `.wasm` bytes.
//!
//! Section + tag names are sourced from
//! [`cc_lb_plugin_wire::schema`] so the host, the
//! `cc-lb-pdk-wasmtime-macros` codegen, and this gate share a single
//! source of truth.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::error::WasmtimeRuntimeError;
use cc_lb_plugin_wire::metadata::PluginMetadata;
use cc_lb_plugin_wire::schema::{HookKind, ProviderFamily, WireSchema, WireVersion, host_supports};
use wasmtime::wasmparser::{ExternalKind, Parser, Payload};

const PLUGIN_META_SECTION: &str = "cc_lb.plugin.v2";
const REBUILD_HINT: &str =
    "rebuild the plugin with the cc-lb plugin crates that match this server, then upload it again";
const REQUIRED_MEMORY_EXPORT: &str = "memory";
const ALWAYS_REQUIRED_FUNC_EXPORTS: &[&str] = &["cc_lb_alloc", "cc_lb_free"];
const SHAPE_OWNED_HOOKS: [HookKind; 5] = [
    HookKind::Shape,
    HookKind::TransformResponse,
    HookKind::TransformSseEvent,
    HookKind::TransformRealtimeFrame,
    HookKind::ShapeEnvelopeGemini,
];

/// Outcome of [`inspect_wasm`].
#[derive(Debug, Clone)]
pub struct ModuleInspection {
    pub metadata: PluginMetadata,
    /// Uniform wire version per [`HookKind`] when all declared entrypoints for that hook match.
    /// Omitted when a hook declares mixed wire versions across providers; use
    /// [`Self::entrypoint_versions`] or [`Self::hook_version_for`] in that case.
    pub hook_versions: BTreeMap<HookKind, WireVersion>,
    /// Uniform schema fingerprint per [`HookKind`], omitted on mixed-version hooks.
    pub hook_fingerprints: BTreeMap<HookKind, [u8; 32]>,
    /// Declared wire version for every provider-qualified `(HookKind, ProviderFamily)` entrypoint.
    pub entrypoint_versions: BTreeMap<(HookKind, ProviderFamily), WireVersion>,
    /// Validated schema fingerprint for every provider-qualified entrypoint.
    pub entrypoint_fingerprints: BTreeMap<(HookKind, ProviderFamily), [u8; 32]>,
}

impl ModuleInspection {
    /// Returns the declared wire version for a provider-qualified hook entrypoint.
    #[must_use]
    pub fn hook_version_for(
        &self,
        hook: HookKind,
        provider: ProviderFamily,
    ) -> Option<WireVersion> {
        self.entrypoint_versions.get(&(hook, provider)).copied()
    }

    /// Returns the validated schema fingerprint for a provider-qualified hook entrypoint.
    #[must_use]
    pub fn hook_fingerprint_for(
        &self,
        hook: HookKind,
        provider: ProviderFamily,
    ) -> Option<[u8; 32]> {
        self.entrypoint_fingerprints.get(&(hook, provider)).copied()
    }
}

enum InspectionScope {
    Slot(HookKind),
    DeclaredHooks,
}

/// Walk `wasm` bytes once, enforcing the structural invariants in the
/// module docs. The check is purely structural and never executes guest
/// code.
pub fn inspect_wasm(kind: HookKind, wasm: &[u8]) -> Result<ModuleInspection, WasmtimeRuntimeError> {
    inspect_wasm_with_scope(InspectionScope::Slot(kind), wasm)
}

/// Inspect an artifact against every metadata-declared hook contract without
/// selecting a runtime slot.
pub fn inspect_wasm_agnostic(wasm: &[u8]) -> Result<ModuleInspection, WasmtimeRuntimeError> {
    inspect_wasm_with_scope(InspectionScope::DeclaredHooks, wasm)
}

fn inspect_wasm_with_scope(
    scope: InspectionScope,
    wasm: &[u8],
) -> Result<ModuleInspection, WasmtimeRuntimeError> {
    let mut observed_sections: HashMap<String, [u8; 32]> = HashMap::new();
    let mut plugin_metadata: Option<Vec<u8>> = None;
    let mut found_func_exports: HashSet<String> = HashSet::new();
    let mut found_memory_export = false;

    for payload in Parser::new(0).parse_all(wasm) {
        let payload = payload.map_err(|e| WasmtimeRuntimeError::ModuleRejected {
            reason: format!("wasm parse error: {e}"),
        })?;

        match payload {
            Payload::ImportSection(imports) => {
                let count = imports.into_imports().count();
                if count > 0 {
                    return Err(WasmtimeRuntimeError::ModuleRejected {
                        reason: format!(
                            "plugin module imports {count} item(s); Stage 1 disallows every host import",
                        ),
                    });
                }
            }
            Payload::ExportSection(exports) => {
                for export in exports {
                    let export = export.map_err(|e| WasmtimeRuntimeError::ModuleRejected {
                        reason: format!("invalid export entry: {e}"),
                    })?;
                    match export.kind {
                        ExternalKind::Func => {
                            found_func_exports.insert(export.name.to_owned());
                        }
                        ExternalKind::Memory if export.name == REQUIRED_MEMORY_EXPORT => {
                            found_memory_export = true;
                        }
                        _ => {}
                    }
                }
            }
            Payload::CustomSection(section) => {
                let name = section.name();
                if name == PLUGIN_META_SECTION {
                    if plugin_metadata.is_some() {
                        return Err(WasmtimeRuntimeError::ModuleRejected {
                            reason: format!(
                                "plugin must contain exactly one `{PLUGIN_META_SECTION}` metadata section"
                            ),
                        });
                    }
                    plugin_metadata = Some(section.data().to_vec());
                }
                if name.starts_with("cc_lb.schema.") {
                    let data = section.data();
                    if data.len() != 32 {
                        return Err(WasmtimeRuntimeError::ModuleRejected {
                            reason: format!(
                                "`{name}` section is {} bytes; expected 32",
                                data.len()
                            ),
                        });
                    }
                    let mut buf = [0u8; 32];
                    buf.copy_from_slice(data);
                    observed_sections.insert(name.to_owned(), buf);
                }
            }
            _ => {}
        }
    }

    let metadata_bytes =
        plugin_metadata
            .as_deref()
            .ok_or_else(|| WasmtimeRuntimeError::ModuleRejected {
                reason: format!(
                    "missing required `{PLUGIN_META_SECTION}` custom section; {REBUILD_HINT}"
                ),
            })?;
    let metadata = PluginMetadata::parse(metadata_bytes).map_err(|error| {
        WasmtimeRuntimeError::ModuleRejected {
            reason: format!("invalid `{PLUGIN_META_SECTION}` metadata: {error}"),
        }
    })?;

    reject_non_response_noop_modes(&metadata)?;
    validate_export_inventory(&metadata, &found_func_exports)?;
    match scope {
        InspectionScope::Slot(kind) => require_hooks_for_slot(kind, &metadata)?,
        InspectionScope::DeclaredHooks => require_declared_hook_contracts(&metadata)?,
    }

    if !found_memory_export {
        return Err(WasmtimeRuntimeError::ModuleRejected {
            reason: format!("missing required export `{REQUIRED_MEMORY_EXPORT}` (Memory)"),
        });
    }
    for needed in ALWAYS_REQUIRED_FUNC_EXPORTS {
        if !found_func_exports.contains(*needed) {
            return Err(WasmtimeRuntimeError::ModuleRejected {
                reason: format!("missing required function export `{needed}`"),
            });
        }
    }

    let mut hook_versions = BTreeMap::new();
    let mut hook_fingerprints = BTreeMap::new();
    let mut entrypoint_versions = BTreeMap::new();
    let mut entrypoint_fingerprints = BTreeMap::new();
    let mut mixed_hooks = HashSet::new();
    for (hook_name, hook_metadata) in &metadata.hooks {
        let (hook, provider) = HookKind::parse_entrypoint(hook_name).ok_or_else(|| {
            WasmtimeRuntimeError::ModuleRejected {
                reason: format!("unknown hook `{hook_name}` in metadata"),
            }
        })?;
        let wire_version = WireVersion::from_u8(hook_metadata.wire_version).ok_or_else(|| {
            WasmtimeRuntimeError::ModuleRejected {
                reason: format!(
                    "hook `{}` declares unsupported wire version {}; {REBUILD_HINT}",
                    hook.as_str(),
                    hook_metadata.wire_version
                ),
            }
        })?;
        if !host_supports(hook, wire_version) {
            return Err(WasmtimeRuntimeError::ModuleRejected {
                reason: format!(
                    "host does not support hook `{hook_name}` wire version {}; {REBUILD_HINT}",
                    wire_version.as_u8()
                ),
            });
        }
        let needed_export = hook.qualified_export_name(provider);
        if !found_func_exports.contains(needed_export) {
            return Err(WasmtimeRuntimeError::ModuleRejected {
                reason: format!(
                    "missing required function export `{needed_export}` for declared hook `{}`",
                    hook.as_str()
                ),
            });
        }

        let section_name = schema_section_name(hook, wire_version);
        let observed = observed_sections
            .get(&section_name)
            .copied()
            .ok_or_else(|| WasmtimeRuntimeError::ModuleRejected {
                reason: format!(
                    "missing `{section_name}` custom section for declared hook `{}`",
                    hook.as_str()
                ),
            })?;
        let expected = expected_fingerprint(hook, wire_version).ok_or_else(|| {
            WasmtimeRuntimeError::ModuleRejected {
                reason: format!(
                    "host has no schema for hook `{}` wire version {}",
                    hook.as_str(),
                    wire_version.as_u8()
                ),
            }
        })?;
        if observed != expected {
            return Err(WasmtimeRuntimeError::ModuleRejected {
                reason: format!(
                    "`{section_name}` hash mismatch (host expects {} but plugin shipped {}); {REBUILD_HINT}",
                    hex32(&expected),
                    hex32(&observed),
                ),
            });
        }
        entrypoint_versions.insert((hook, provider), wire_version);
        entrypoint_fingerprints.insert((hook, provider), observed);
        if !mixed_hooks.contains(&hook) {
            if let Some(&existing) = hook_versions.get(&hook) {
                if existing != wire_version {
                    mixed_hooks.insert(hook);
                    hook_versions.remove(&hook);
                    hook_fingerprints.remove(&hook);
                }
            } else {
                hook_versions.insert(hook, wire_version);
                hook_fingerprints.insert(hook, observed);
            }
        }
    }

    Ok(ModuleInspection {
        metadata,
        hook_versions,
        hook_fingerprints,
        entrypoint_versions,
        entrypoint_fingerprints,
    })
}

fn require_hooks_for_slot(
    kind: HookKind,
    metadata: &PluginMetadata,
) -> Result<(), WasmtimeRuntimeError> {
    if metadata.hooks.keys().any(|name| {
        HookKind::parse_entrypoint(name).is_some_and(|(hook, _)| match kind {
            HookKind::Filter => hook == HookKind::Filter,
            HookKind::Shape => SHAPE_OWNED_HOOKS.contains(&hook),
            _ => false,
        })
    }) {
        require_declared_hook_contracts(metadata)
    } else {
        match kind {
            HookKind::TransformResponse
            | HookKind::TransformSseEvent
            | HookKind::TransformRealtimeFrame => reject_shape_owned_hook_as_slot(kind),
            _ => Err(WasmtimeRuntimeError::ModuleRejected {
                reason: format!(
                    "metadata does not declare required `{}` hook for this slot",
                    kind.as_str()
                ),
            }),
        }
    }
}

fn require_declared_hook_contracts(metadata: &PluginMetadata) -> Result<(), WasmtimeRuntimeError> {
    // The Gemini envelope transform is a provider-specific extension of the
    // Gemini shape contract, not an independent shape owner.
    if metadata
        .hooks
        .contains_key(HookKind::ShapeEnvelopeGemini.as_str())
        && !metadata.hooks.contains_key("shape_gemini")
    {
        return Err(WasmtimeRuntimeError::ModuleRejected {
            reason: "shape_envelope_gemini requires a declared shape hook for provider `gemini`"
                .into(),
        });
    }
    Ok(())
}

fn reject_shape_owned_hook_as_slot(hook: HookKind) -> Result<(), WasmtimeRuntimeError> {
    Err(WasmtimeRuntimeError::ModuleRejected {
        reason: format!(
            "hook `{}` is shape-owned and cannot be admitted as a standalone slot",
            hook.as_str()
        ),
    })
}

fn reject_non_response_noop_modes(metadata: &PluginMetadata) -> Result<(), WasmtimeRuntimeError> {
    for (name, hook_metadata) in &metadata.hooks {
        if HookKind::parse_entrypoint(name).is_some_and(|(hook, _)| {
            matches!(
                hook,
                HookKind::Filter | HookKind::Shape | HookKind::ShapeEnvelopeGemini
            )
        }) && hook_metadata.mode.is_noop()
        {
            return Err(WasmtimeRuntimeError::ModuleRejected {
                reason: format!(
                    "hook `{}` cannot declare mode `noop`; no-op is only valid for shape-owned response hooks",
                    name,
                ),
            });
        }
    }
    Ok(())
}

fn validate_export_inventory(
    metadata: &PluginMetadata,
    exports: &HashSet<String>,
) -> Result<(), WasmtimeRuntimeError> {
    for export in exports {
        let Some(name) = export.strip_prefix("cc_lb_") else {
            continue;
        };
        if name == "alloc" || name == "free" {
            continue;
        }
        let reserved = [
            "filter",
            "shape",
            "transform_response",
            "transform_sse_event",
            "transform_realtime_frame",
            "shape_envelope_gemini",
        ];
        let reserved = reserved
            .iter()
            .any(|stem| name == *stem || name.starts_with(&format!("{stem}_")));
        if reserved
            && (HookKind::parse_entrypoint(name).is_none() || !metadata.hooks.contains_key(name))
        {
            return Err(WasmtimeRuntimeError::ModuleRejected {
                reason: format!("unrecognized or undeclared plugin entrypoint `{export}`"),
            });
        }
    }
    Ok(())
}

pub(crate) fn schema_section_name(hook: HookKind, version: WireVersion) -> String {
    format!("{}.{}", hook.section_prefix(), version.as_str())
}

pub(crate) fn expected_fingerprint(hook: HookKind, version: WireVersion) -> Option<[u8; 32]> {
    match (hook, version) {
        (HookKind::Filter, WireVersion::V3) => {
            Some(<cc_lb_plugin_wire::v3::FilterRequest as WireSchema>::FINGERPRINT)
        }
        (HookKind::Filter, WireVersion::V4) => {
            Some(<cc_lb_plugin_wire::v4::FilterRequest as WireSchema>::FINGERPRINT)
        }
        (HookKind::Filter, WireVersion::V5) => {
            Some(<cc_lb_plugin_wire::v5::FilterRequest as WireSchema>::FINGERPRINT)
        }
        (HookKind::Shape, WireVersion::V2) => {
            Some(<cc_lb_plugin_wire::v2::ShapeRequest as WireSchema>::FINGERPRINT)
        }
        (HookKind::Shape, WireVersion::V3) => {
            Some(<cc_lb_plugin_wire::v3::ShapeContract as WireSchema>::FINGERPRINT)
        }
        (HookKind::TransformResponse, WireVersion::V2) => {
            Some(<cc_lb_plugin_wire::v2::TransformResponseRequest as WireSchema>::FINGERPRINT)
        }
        (HookKind::TransformSseEvent, WireVersion::V2) => {
            Some(<cc_lb_plugin_wire::v2::TransformSseEventRequest as WireSchema>::FINGERPRINT)
        }
        (HookKind::TransformRealtimeFrame, WireVersion::V2) => {
            Some(<cc_lb_plugin_wire::v2::TransformRealtimeFrameRequest as WireSchema>::FINGERPRINT)
        }
        (HookKind::ShapeEnvelopeGemini, WireVersion::V2) => {
            Some(<cc_lb_plugin_wire::v2::ShapeEnvelopeGeminiRequest as WireSchema>::FINGERPRINT)
        }
        _ => None,
    }
}

fn hex32(bytes: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter_v3_section_bytes() -> Vec<u8> {
        expected_fingerprint(HookKind::Filter, WireVersion::V3)
            .expect("filter V3 schema")
            .to_vec()
    }
    fn filter_v4_section_bytes() -> Vec<u8> {
        expected_fingerprint(HookKind::Filter, WireVersion::V4)
            .expect("filter V4 schema")
            .to_vec()
    }
    fn shape_v2_section_bytes() -> Vec<u8> {
        expected_fingerprint(HookKind::Shape, WireVersion::V2)
            .expect("shape V2 schema")
            .to_vec()
    }
    fn transform_response_v2_section_bytes() -> Vec<u8> {
        expected_fingerprint(HookKind::TransformResponse, WireVersion::V2)
            .expect("transform response V2 schema")
            .to_vec()
    }
    fn transform_sse_event_v2_section_bytes() -> Vec<u8> {
        expected_fingerprint(HookKind::TransformSseEvent, WireVersion::V2)
            .expect("transform SSE V2 schema")
            .to_vec()
    }

    fn filter_v3_metadata_section(hook: &str) -> Vec<u8> {
        format!(
            r#"{{"name":"x","version":"0.0.1","description":"test plugin","usage":"test usage","hooks":{{"{hook}":{{"wire_version":3,"description":"{hook} hook","usage":"call {hook}","mode":"active"}}}}}}"#
        )
        .into_bytes()
    }

    fn filter_v4_metadata_section(hook: &str) -> Vec<u8> {
        format!(
            r#"{{"name":"x","version":"0.0.1","description":"test plugin","usage":"test usage","hooks":{{"{hook}":{{"wire_version":4,"description":"{hook} hook","usage":"call {hook}","mode":"active"}}}}}}"#
        )
        .into_bytes()
    }

    fn shape_v2_metadata_section(hook: &str) -> Vec<u8> {
        format!(
            r#"{{"name":"x","version":"0.0.1","description":"test plugin","usage":"test usage","hooks":{{"{hook}":{{"wire_version":2,"description":"{hook} hook","usage":"call {hook}","mode":"active"}}}}}}"#
        )
        .into_bytes()
    }

    fn shape_owned_metadata_section(transform_response_mode: &str, sse_mode: &str) -> Vec<u8> {
        format!(
            r#"{{"name":"x","version":"0.0.1","description":"test plugin","usage":"test usage","hooks":{{"shape_anthropic":{{"wire_version":2,"description":"shape hook","usage":"call shape","mode":"active"}},"transform_response_anthropic":{{"wire_version":2,"description":"transform_response hook","usage":"call transform_response","mode":"{transform_response_mode}"}},"transform_sse_event_anthropic":{{"wire_version":2,"description":"transform_sse_event hook","usage":"call transform_sse_event","mode":"{sse_mode}"}}}}}}"#
        )
        .into_bytes()
    }

    fn shape_owned_metadata_without_response_mode() -> Vec<u8> {
        r#"{"name":"x","version":"0.0.1","description":"test plugin","usage":"test usage","hooks":{"shape_anthropic":{"wire_version":2,"description":"shape hook","usage":"call shape","mode":"active"},"transform_response_anthropic":{"wire_version":2,"description":"transform_response hook","usage":"call transform_response"},"transform_sse_event_anthropic":{"wire_version":2,"description":"transform_sse_event hook","usage":"call transform_sse_event","mode":"noop"}}}"#
            .as_bytes()
            .to_vec()
    }

    fn shape_noop_metadata_section() -> Vec<u8> {
        r#"{"name":"x","version":"0.0.1","description":"test plugin","usage":"test usage","hooks":{"shape_anthropic":{"wire_version":2,"description":"shape hook","usage":"call shape","mode":"noop"},"transform_response_anthropic":{"wire_version":2,"description":"transform_response hook","usage":"call transform_response","mode":"noop"},"transform_sse_event_anthropic":{"wire_version":2,"description":"transform_sse_event hook","usage":"call transform_sse_event","mode":"noop"}}}"#
            .as_bytes()
            .to_vec()
    }

    fn wat_with_custom_sections(wat: &str, sections: &[(&str, &[u8])]) -> Vec<u8> {
        let mut module = wat::parse_str(wat).expect("valid wat");
        for (name, data) in sections {
            append_custom_section(&mut module, name, data);
        }
        module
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

    fn bare_filter_plugin_wat() -> &'static str {
        r#"
        (module
            (memory (export "memory") 1)
            (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 0)
            (func (export "cc_lb_free") (param i32 i32 i32))
            (func (export "cc_lb_filter") (param i32 i32) (result i64) i64.const 0)
        )
        "#
    }

    fn qualified_filter_v3_plugin_wat(provider: &str) -> String {
        format!(
            r#"
        (module
            (memory (export "memory") 1)
            (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 0)
            (func (export "cc_lb_free") (param i32 i32 i32))
            (func (export "cc_lb_filter_{provider}") (param i32 i32) (result i64) i64.const 0)
        )
        "#
        )
    }

    fn shape_owned_plugin_wat() -> &'static str {
        r#"
        (module
            (memory (export "memory") 1)
            (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 0)
            (func (export "cc_lb_free") (param i32 i32 i32))
            (func (export "cc_lb_shape_anthropic") (param i32 i32) (result i64) i64.const 0)
            (func (export "cc_lb_transform_response_anthropic") (param i32 i32) (result i64) i64.const 0)
            (func (export "cc_lb_transform_sse_event_anthropic") (param i32 i32) (result i64) i64.const 0)
        )
        "#
    }

    #[test]
    fn accepts_provider_qualified_filter_v3_plugin() {
        for provider in ["anthropic", "openai", "gemini", "xai", "muse"] {
            let wat = qualified_filter_v3_plugin_wat(provider);
            let hook_name = format!("filter_{provider}");
            let bytes = wat_with_custom_sections(
                &wat,
                &[
                    (
                        &schema_section_name(HookKind::Filter, WireVersion::V3),
                        &filter_v3_section_bytes(),
                    ),
                    ("cc_lb.plugin.v2", &filter_v3_metadata_section(&hook_name)),
                ],
            );
            let inspection = inspect_wasm(HookKind::Filter, &bytes).expect("filter V3 plugin OK");
            assert_eq!(inspection.metadata.name, "x");
            assert_eq!(inspection.hook_fingerprints.len(), 1);
            assert_eq!(inspection.hook_versions[&HookKind::Filter], WireVersion::V3);
        }
    }

    #[test]
    fn rejects_v1_metadata_section() {
        let wat = qualified_filter_v3_plugin_wat("anthropic");
        let bytes = wat_with_custom_sections(
            &wat,
            &[
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V3),
                    &filter_v3_section_bytes(),
                ),
                (
                    "cc_lb.plugin.v1",
                    &filter_v3_metadata_section("filter_anthropic"),
                ),
            ],
        );
        let err = inspect_wasm(HookKind::Filter, &bytes).expect_err("v1 metadata must reject");
        assert!(format!("{err}").contains("cc_lb.plugin.v2"), "got: {err}");
        assert!(
            format!("{err}").contains("rebuild the plugin"),
            "got: {err}"
        );
    }

    #[test]
    fn rejects_bare_filter_v3_plugin_as_unqualified() {
        let bytes = wat_with_custom_sections(
            bare_filter_plugin_wat(),
            &[
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V3),
                    &filter_v3_section_bytes(),
                ),
                ("cc_lb.plugin.v2", &filter_v3_metadata_section("filter")),
            ],
        );
        let error = inspect_wasm(HookKind::Filter, &bytes).expect_err("bare V3 must reject");
        assert!(
            format!("{error}").contains("unrecognized or undeclared")
                || format!("{error}").contains("unknown hook"),
            "got: {error}"
        );
    }

    #[test]
    fn rejects_legacy_filter_wire_versions() {
        let wat = qualified_filter_v3_plugin_wat("anthropic");
        for legacy_version in [1u8, 2u8] {
            let metadata = format!(
                r#"{{"name":"x","version":"0.0.1","description":"test plugin","usage":"test usage","hooks":{{"filter_anthropic":{{"wire_version":{legacy_version},"description":"filter hook","usage":"call filter","mode":"active"}}}}}}"#
            );
            let bytes = wat_with_custom_sections(&wat, &[("cc_lb.plugin.v2", metadata.as_bytes())]);
            let error = inspect_wasm(HookKind::Filter, &bytes)
                .expect_err("legacy filter wire version must reject");
            let msg = format!("{error}");
            assert!(
                msg.contains("unsupported wire version") || msg.contains("does not support"),
                "got: {msg}"
            );
        }
    }

    #[test]
    fn accepts_shape_plugin_with_shape_response_hooks_and_noop_modes() {
        let bytes = wat_with_custom_sections(
            shape_owned_plugin_wat(),
            &[
                (
                    &schema_section_name(HookKind::Shape, WireVersion::V2),
                    &shape_v2_section_bytes(),
                ),
                (
                    &schema_section_name(HookKind::TransformResponse, WireVersion::V2),
                    &transform_response_v2_section_bytes(),
                ),
                (
                    &schema_section_name(HookKind::TransformSseEvent, WireVersion::V2),
                    &transform_sse_event_v2_section_bytes(),
                ),
                (
                    "cc_lb.plugin.v2",
                    &shape_owned_metadata_section("noop", "noop"),
                ),
            ],
        );
        let inspection = inspect_wasm(HookKind::Shape, &bytes).expect("shape V2 plugin OK");
        assert_eq!(inspection.hook_versions[&HookKind::Shape], WireVersion::V2);
        assert_eq!(
            inspection.hook_versions[&HookKind::TransformResponse],
            WireVersion::V2
        );
        assert_eq!(
            inspection.hook_versions[&HookKind::TransformSseEvent],
            WireVersion::V2
        );
    }

    #[test]
    fn accepts_independent_shape_without_response_hooks() {
        let bytes = wat_with_custom_sections(
            r#"
            (module
                (memory (export "memory") 1)
                (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 0)
                (func (export "cc_lb_free") (param i32 i32 i32))
                (func (export "cc_lb_shape_anthropic") (param i32 i32) (result i64) i64.const 0)
            )
            "#,
            &[
                (
                    &schema_section_name(HookKind::Shape, WireVersion::V2),
                    &shape_v2_section_bytes(),
                ),
                (
                    "cc_lb.plugin.v2",
                    &shape_v2_metadata_section("shape_anthropic"),
                ),
            ],
        );
        let inspection =
            inspect_wasm(HookKind::Shape, &bytes).expect("independent shape V2 plugin OK");
        assert_eq!(inspection.hook_versions[&HookKind::Shape], WireVersion::V2);
    }

    #[test]
    fn rejects_shape_wire_v1() {
        let metadata = br#"{"name":"x","version":"0.0.1","description":"test plugin","usage":"test usage","hooks":{"shape_anthropic":{"wire_version":1,"description":"shape hook","usage":"call shape","mode":"active"}}}"#;
        let bytes = wat_with_custom_sections(
            r#"
            (module
                (memory (export "memory") 1)
                (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 0)
                (func (export "cc_lb_free") (param i32 i32 i32))
                (func (export "cc_lb_shape_anthropic") (param i32 i32) (result i64) i64.const 0)
            )
            "#,
            &[("cc_lb.plugin.v2", metadata)],
        );
        let err = inspect_wasm(HookKind::Shape, &bytes).expect_err("shape v1 must reject");
        assert!(
            format!("{err}").contains("unsupported wire version"),
            "got: {err}"
        );
    }

    #[test]
    fn rejects_shape_response_hook_without_explicit_mode() {
        let bytes = wat_with_custom_sections(
            shape_owned_plugin_wat(),
            &[
                (
                    &schema_section_name(HookKind::Shape, WireVersion::V2),
                    &shape_v2_section_bytes(),
                ),
                (
                    &schema_section_name(HookKind::TransformResponse, WireVersion::V2),
                    &transform_response_v2_section_bytes(),
                ),
                (
                    &schema_section_name(HookKind::TransformSseEvent, WireVersion::V2),
                    &transform_sse_event_v2_section_bytes(),
                ),
                (
                    "cc_lb.plugin.v2",
                    &shape_owned_metadata_without_response_mode(),
                ),
            ],
        );
        let err = inspect_wasm(HookKind::Shape, &bytes).expect_err("response mode required");
        let msg = format!("{err}");
        assert!(msg.contains("missing field `mode`"), "got: {msg}");
    }

    #[test]
    fn rejects_noop_mode_on_primary_shape_hook() {
        let bytes = wat_with_custom_sections(
            shape_owned_plugin_wat(),
            &[
                (
                    &schema_section_name(HookKind::Shape, WireVersion::V2),
                    &shape_v2_section_bytes(),
                ),
                (
                    &schema_section_name(HookKind::TransformResponse, WireVersion::V2),
                    &transform_response_v2_section_bytes(),
                ),
                (
                    &schema_section_name(HookKind::TransformSseEvent, WireVersion::V2),
                    &transform_sse_event_v2_section_bytes(),
                ),
                ("cc_lb.plugin.v2", &shape_noop_metadata_section()),
            ],
        );
        let err = inspect_wasm(HookKind::Shape, &bytes).expect_err("shape hook cannot be noop");
        let msg = format!("{err}");
        assert!(msg.contains("shape") && msg.contains("noop"), "got: {msg}");
    }

    #[test]
    fn rejects_filter_without_schema_section() {
        let wat = qualified_filter_v3_plugin_wat("anthropic");
        let bytes = wat_with_custom_sections(
            &wat,
            &[(
                "cc_lb.plugin.v2",
                &filter_v3_metadata_section("filter_anthropic"),
            )],
        );
        let err = inspect_wasm(HookKind::Filter, &bytes).expect_err("missing section");
        let msg = format!("{err}");
        assert!(msg.contains("cc_lb.schema.filter.v3"), "got: {msg}");
    }

    #[test]
    fn rejects_filter_wrong_hash() {
        let wat = qualified_filter_v3_plugin_wat("anthropic");
        let bytes = wat_with_custom_sections(
            &wat,
            &[
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V3),
                    &[0u8; 32],
                ),
                (
                    "cc_lb.plugin.v2",
                    &filter_v3_metadata_section("filter_anthropic"),
                ),
            ],
        );
        let err = inspect_wasm(HookKind::Filter, &bytes).expect_err("bad hash");
        let msg = format!("{err}");
        assert!(msg.contains("hash mismatch"), "got: {msg}");
    }

    #[test]
    fn rejects_imports_for_any_kind() {
        let bytes = wat_with_custom_sections(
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
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V3),
                    &filter_v3_section_bytes(),
                ),
                (
                    "cc_lb.plugin.v2",
                    &filter_v3_metadata_section("filter_anthropic"),
                ),
            ],
        );
        let err = inspect_wasm(HookKind::Filter, &bytes).expect_err("import rejected");
        let msg = format!("{err}");
        assert!(msg.contains("disallows every host import"), "got: {msg}");
    }

    #[test]
    fn rejects_missing_alloc_or_free() {
        let bytes = wat_with_custom_sections(
            r#"
            (module
                (memory (export "memory") 1)
                (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 0)
                (func (export "cc_lb_filter_anthropic") (param i32 i32) (result i64) i64.const 0)
            )
            "#,
            &[
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V3),
                    &filter_v3_section_bytes(),
                ),
                (
                    "cc_lb.plugin.v2",
                    &filter_v3_metadata_section("filter_anthropic"),
                ),
            ],
        );
        let err = inspect_wasm(HookKind::Filter, &bytes).expect_err("missing free");
        let msg = format!("{err}");
        assert!(msg.contains("cc_lb_free"), "got: {msg}");
    }

    #[test]
    fn filter_module_rejected_for_shape_slot() {
        let wat = qualified_filter_v3_plugin_wat("anthropic");
        let bytes = wat_with_custom_sections(
            &wat,
            &[
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V3),
                    &filter_v3_section_bytes(),
                ),
                (
                    "cc_lb.plugin.v2",
                    &filter_v3_metadata_section("filter_anthropic"),
                ),
            ],
        );
        let err = inspect_wasm(HookKind::Shape, &bytes).expect_err("kind mismatch");
        let msg = format!("{err}");
        assert!(
            msg.contains("does not declare required `shape`"),
            "got: {msg}"
        );
    }

    #[test]
    fn qualified_v2_shape_contracts_are_checked_per_provider() {
        use cc_lb_plugin_wire::metadata::{HookMetadata, HookMode};

        let hook = |name: &str| HookMetadata {
            wire_version: 2,
            description: format!("{name} hook"),
            usage: format!("call {name}"),
            mode: HookMode::Active,
        };
        let mut hooks = BTreeMap::new();
        hooks.insert("shape_openai".to_owned(), hook("shape_openai"));
        hooks.insert(
            "transform_response_openai".to_owned(),
            hook("transform_response_openai"),
        );
        hooks.insert(
            "transform_sse_event_openai".to_owned(),
            hook("transform_sse_event_openai"),
        );
        let metadata = PluginMetadata {
            name: "qualified".into(),
            version: "0.0.1".into(),
            description: "qualified test".into(),
            usage: "test only".into(),
            hooks,
        };

        assert!(require_declared_hook_contracts(&metadata).is_ok());
    }

    #[test]
    fn envelope_hook_requires_a_gemini_shape_contract() {
        use cc_lb_plugin_wire::metadata::{HookMetadata, HookMode};

        let mut hooks = BTreeMap::new();
        hooks.insert(
            "shape_envelope_gemini".to_owned(),
            HookMetadata {
                wire_version: 2,
                description: "envelope".into(),
                usage: "test only".into(),
                mode: HookMode::Active,
            },
        );
        let metadata = PluginMetadata {
            name: "envelope".into(),
            version: "0.0.1".into(),
            description: "envelope test".into(),
            usage: "test only".into(),
            hooks,
        };

        let error = require_declared_hook_contracts(&metadata)
            .expect_err("envelope cannot be admitted without shape ownership");
        assert!(format!("{error}").contains("shape"));
    }

    #[test]
    fn mixed_wire_versions_for_same_hook_preserve_per_provider_entries_and_omit_ambiguous_aggregate()
     {
        let shape_v3_section = expected_fingerprint(HookKind::Shape, WireVersion::V3)
            .expect("shape V3 schema")
            .to_vec();
        let metadata = br#"{"name":"mixed-shape","version":"0.1.0","description":"mixed wire versions","usage":"shape test","hooks":{"shape_anthropic":{"wire_version":2,"description":"anthropic v2","usage":"use v2","mode":"active"},"shape_openai":{"wire_version":3,"description":"openai v3","usage":"use v3","mode":"active"}}}"#;
        let bytes = wat_with_custom_sections(
            r#"
            (module
                (memory (export "memory") 1)
                (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 0)
                (func (export "cc_lb_free") (param i32 i32 i32))
                (func (export "cc_lb_shape_anthropic") (param i32 i32) (result i64) i64.const 0)
                (func (export "cc_lb_shape_openai") (param i32 i32) (result i64) i64.const 0)
            )
            "#,
            &[
                (
                    &schema_section_name(HookKind::Shape, WireVersion::V2),
                    &shape_v2_section_bytes(),
                ),
                (
                    &schema_section_name(HookKind::Shape, WireVersion::V3),
                    &shape_v3_section,
                ),
                ("cc_lb.plugin.v2", metadata),
            ],
        );

        let inspection = inspect_wasm(HookKind::Shape, &bytes).expect("mixed v2/v3 shape OK");
        assert_eq!(
            inspection.hook_version_for(HookKind::Shape, ProviderFamily::Anthropic),
            Some(WireVersion::V2)
        );
        assert_eq!(
            inspection.hook_version_for(HookKind::Shape, ProviderFamily::Openai),
            Some(WireVersion::V3)
        );
        assert_eq!(
            inspection.hook_fingerprint_for(HookKind::Shape, ProviderFamily::Anthropic),
            expected_fingerprint(HookKind::Shape, WireVersion::V2)
        );
        assert_eq!(
            inspection.hook_fingerprint_for(HookKind::Shape, ProviderFamily::Openai),
            expected_fingerprint(HookKind::Shape, WireVersion::V3)
        );
        assert!(!inspection.hook_versions.contains_key(&HookKind::Shape));
        assert!(!inspection.hook_fingerprints.contains_key(&HookKind::Shape));
    }

    #[test]
    fn accepts_provider_qualified_filter_v4_plugin() {
        for provider in ["anthropic", "openai", "gemini", "xai", "muse"] {
            let wat = qualified_filter_v3_plugin_wat(provider);
            let hook_name = format!("filter_{provider}");
            let bytes = wat_with_custom_sections(
                &wat,
                &[
                    (
                        &schema_section_name(HookKind::Filter, WireVersion::V4),
                        &filter_v4_section_bytes(),
                    ),
                    ("cc_lb.plugin.v2", &filter_v4_metadata_section(&hook_name)),
                ],
            );
            let inspection = inspect_wasm(HookKind::Filter, &bytes).expect("filter V4 plugin OK");
            assert_eq!(inspection.metadata.name, "x");
            assert_eq!(inspection.hook_fingerprints.len(), 1);
            assert_eq!(inspection.hook_versions[&HookKind::Filter], WireVersion::V4);
        }
    }

    fn filter_metadata_section(hook: &str, wire_version: u8) -> Vec<u8> {
        format!(
            r#"{{"name":"x","version":"0.0.1","description":"test plugin","usage":"test usage","hooks":{{"{hook}":{{"wire_version":{wire_version},"description":"{hook} hook","usage":"call {hook}","mode":"active"}}}}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn accepts_provider_qualified_filter_v5_plugin() {
        let fingerprint =
            expected_fingerprint(HookKind::Filter, WireVersion::V5).expect("filter V5 schema");
        for provider in ["anthropic", "openai", "gemini", "xai", "muse"] {
            let wat = qualified_filter_v3_plugin_wat(provider);
            let bytes = wat_with_custom_sections(
                &wat,
                &[
                    (
                        &schema_section_name(HookKind::Filter, WireVersion::V5),
                        &fingerprint,
                    ),
                    (
                        "cc_lb.plugin.v2",
                        &filter_metadata_section(&format!("filter_{provider}"), 5),
                    ),
                ],
            );
            let inspection = inspect_wasm(HookKind::Filter, &bytes).expect("filter V5 plugin OK");
            assert_eq!(inspection.hook_versions[&HookKind::Filter], WireVersion::V5);
        }
    }

    #[test]
    fn rejects_muse_filter_with_v4_schema_hash_in_v5_slot() {
        let wat = qualified_filter_v3_plugin_wat("muse");
        let bytes = wat_with_custom_sections(
            &wat,
            &[
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V5),
                    &filter_v4_section_bytes(),
                ),
                (
                    "cc_lb.plugin.v2",
                    &filter_metadata_section("filter_muse", 5),
                ),
            ],
        );
        let err = inspect_wasm(HookKind::Filter, &bytes).expect_err("V4 hash in V5 slot");
        assert!(format!("{err}").contains("hash mismatch"), "got: {err}");
    }

    #[test]
    fn rejects_muse_filter_with_unsupported_wire_versions() {
        let wat = qualified_filter_v3_plugin_wat("muse");
        for wire_version in [2, 6] {
            let bytes = wat_with_custom_sections(
                &wat,
                &[(
                    "cc_lb.plugin.v2",
                    &filter_metadata_section("filter_muse", wire_version),
                )],
            );
            assert!(
                inspect_wasm(HookKind::Filter, &bytes).is_err(),
                "filter wire {wire_version} must be rejected"
            );
        }
    }

    #[test]
    fn rejects_filter_v4_with_v3_schema_hash() {
        let wat = qualified_filter_v3_plugin_wat("xai");
        let bytes = wat_with_custom_sections(
            &wat,
            &[
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V4),
                    &filter_v3_section_bytes(),
                ),
                ("cc_lb.plugin.v2", &filter_v4_metadata_section("filter_xai")),
            ],
        );
        let err = inspect_wasm(HookKind::Filter, &bytes).expect_err("V3 hash in V4 slot");
        assert!(format!("{err}").contains("hash mismatch"), "got: {err}");
    }

    #[test]
    fn rejects_filter_v4_fingerprint_from_before_host_time() {
        let previous_descriptor = <cc_lb_plugin_wire::v4::FilterRequest as WireSchema>::DESCRIPTOR
            .replace("now_unix_millis:u64,", "");
        let previous_fingerprint = blake3::hash(previous_descriptor.as_bytes());
        let bytes = wat_with_custom_sections(
            &qualified_filter_v3_plugin_wat("xai"),
            &[
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V4),
                    previous_fingerprint.as_bytes(),
                ),
                ("cc_lb.plugin.v2", &filter_v4_metadata_section("filter_xai")),
            ],
        );
        let err = inspect_wasm(HookKind::Filter, &bytes).expect_err("stale V4 fingerprint");
        assert!(format!("{err}").contains("hash mismatch"), "got: {err}");
    }

    #[test]
    fn mixed_v3_and_v4_filter_hooks_preserve_per_provider_versions() {
        let metadata = br#"{"name":"mixed-filter","version":"0.1.0","description":"mixed filter wire versions","usage":"filter test","hooks":{"filter_anthropic":{"wire_version":3,"description":"anthropic v3","usage":"use v3","mode":"active"},"filter_xai":{"wire_version":4,"description":"xai v4","usage":"use v4","mode":"active"}}}"#;
        let bytes = wat_with_custom_sections(
            r#"
            (module
                (memory (export "memory") 1)
                (func (export "cc_lb_alloc") (param i32 i32) (result i32) i32.const 0)
                (func (export "cc_lb_free") (param i32 i32 i32))
                (func (export "cc_lb_filter_anthropic") (param i32 i32) (result i64) i64.const 0)
                (func (export "cc_lb_filter_xai") (param i32 i32) (result i64) i64.const 0)
            )
            "#,
            &[
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V3),
                    &filter_v3_section_bytes(),
                ),
                (
                    &schema_section_name(HookKind::Filter, WireVersion::V4),
                    &filter_v4_section_bytes(),
                ),
                ("cc_lb.plugin.v2", metadata),
            ],
        );

        let inspection = inspect_wasm(HookKind::Filter, &bytes).expect("mixed v3/v4 filter OK");
        assert_eq!(
            inspection.hook_version_for(HookKind::Filter, ProviderFamily::Anthropic),
            Some(WireVersion::V3)
        );
        assert_eq!(
            inspection.hook_version_for(HookKind::Filter, ProviderFamily::Xai),
            Some(WireVersion::V4)
        );
        assert_eq!(
            inspection.hook_fingerprint_for(HookKind::Filter, ProviderFamily::Anthropic),
            expected_fingerprint(HookKind::Filter, WireVersion::V3)
        );
        assert_eq!(
            inspection.hook_fingerprint_for(HookKind::Filter, ProviderFamily::Xai),
            expected_fingerprint(HookKind::Filter, WireVersion::V4)
        );
        assert!(!inspection.hook_versions.contains_key(&HookKind::Filter));
        assert!(!inspection.hook_fingerprints.contains_key(&HookKind::Filter));
    }
}
