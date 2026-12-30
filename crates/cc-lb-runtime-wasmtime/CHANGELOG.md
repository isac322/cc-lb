# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.0](https://github.com/isac322/cc-lb/compare/cc-lb-runtime-wasmtime-v0.4.0...cc-lb-runtime-wasmtime-v0.5.0) - 2026-12-30

### Added

- add the Muse (Meta) provider with API-key and subscription upstreams ([#1604](https://github.com/isac322/cc-lb/pull/1604))
- *(xai)* [**breaking**] add Tier 2 tools routing, catalog overlay, Option B quota, sync images, and Filter Wire V4 ([#1476](https://github.com/isac322/cc-lb/pull/1476))

### Fixed

- [**breaking**] resolve the regressions and defects found in 3.0.0 release QA ([#1671](https://github.com/isac322/cc-lb/pull/1671))

### Other

- Let the subscription filter control Gemini cache affinity and expose host time to Filter V4 ([#1607](https://github.com/isac322/cc-lb/pull/1607))
- *(deps)* bump wasmtime to 50.0.5 (RUSTSEC-2026-0691..0693) ([#1551](https://github.com/isac322/cc-lb/pull/1551))

### Added

- Admit, probe, and dispatch `muse` provider hooks and Filter Wire V5.

## [0.4.0](https://github.com/isac322/cc-lb/compare/cc-lb-runtime-wasmtime-v0.3.0...cc-lb-runtime-wasmtime-v0.4.0) - 2026-12-07

### Added

- *(plugins)* add Shape Wire V3 passthrough and response-transform bypass ([#1462](https://github.com/isac322/cc-lb/pull/1462))
- add the xAI (Grok) provider with API-key and subscription upstreams ([#1444](https://github.com/isac322/cc-lb/pull/1444))
- *(proxy)* add lifecycle observability and plugin parity for provider WebSockets ([#1147](https://github.com/isac322/cc-lb/pull/1147))
- *(router)* add provider-native prompt-cache locality and pricing ([#1152](https://github.com/isac322/cc-lb/pull/1152))
- [**breaking**] add OpenAI and Gemini upstream support ([#1069](https://github.com/isac322/cc-lb/pull/1069))

### Fixed

- *(wasm)* scope compiled module cache per WasmtimeRuntime ([#1439](https://github.com/isac322/cc-lb/pull/1439))
- *(routing,cache,wasm,limits,auth)* harden routing caches, limit engine, and wasmtime execution [3/6] ([#1406](https://github.com/isac322/cc-lb/pull/1406))
- *(plugins)* [**breaking**] isolate router and shape registrations ([#1303](https://github.com/isac322/cc-lb/pull/1303))
- *(plugins)* select frame-only Shape hooks for native providers ([#1195](https://github.com/isac322/cc-lb/pull/1195))

### Other

- remove dead code, unused deps, and stale configs (wave 3) ([#1404](https://github.com/isac322/cc-lb/pull/1404))
- *(wasm,admin,engine)* consolidate Wasm to Filter V3/Shape V2 and remove dead code ([#1386](https://github.com/isac322/cc-lb/pull/1386))
- *(cd)* optimize dev-image and release CD pipelines ([#1375](https://github.com/isac322/cc-lb/pull/1375))
- *(deps)* [**breaking**] upgrade Rust dependencies, Apalis 1.0, Wasmtime 50, reqwest 0.13, and CI/container pins ([#989](https://github.com/isac322/cc-lb/pull/989))

### Breaking

- Removed V1 wire layouts, legacy V1 guest decoding, legacy unqualified hook exports, and `cc_lb.plugin.v1` compatibility fallbacks; admission now requires `cc_lb.plugin.v2` metadata and provider-qualified exports. Rebuild legacy guests against Filter V3 (`wire = 3`), Shape V2 or V3 (`wire = 2` or `wire = 3`), and V2 transform hooks before upgrading to `0.4.0`.
- `RuntimeSlotKey::new` and `RuntimeSlotKey::global` require an explicit `RuntimeSlotRole`. Filter and Shape registrations of the same module occupy independent slots.
- `ModuleInspection` exposes `entrypoint_versions`, `entrypoint_fingerprints`, `hook_version_for`, and `hook_fingerprint_for` alongside uniform aggregate maps (mixed-version hooks omit ambiguous aggregate entries).

## [0.3.0](https://github.com/isac322/cc-lb/compare/cc-lb-runtime-wasmtime-v0.2.0...cc-lb-runtime-wasmtime-v0.3.0) - 2026-10-31

### Fixed

- *(plugins)* [**breaking**] align public Wasmtime 49 package contracts ([#982](https://github.com/isac322/cc-lb/pull/982))
### Breaking

- Rebuild downstream integrations against Wasmtime 49: the public `Engine`, `Linker`, and `InstancePre` types exposed by the runtime now carry Wasmtime 49 type identity.

### Changed

- Remove Wasmtime's unused global disk-cache feature and its obsolete zstd dependency graph; the runtime's in-process compiled-module cache remains unchanged.

### Security

- Update Wasmtime to 49.0.5 to address the latest Wasmtime RustSec advisories.

## [0.2.0](https://github.com/isac322/cc-lb/compare/cc-lb-runtime-wasmtime-v0.1.4...cc-lb-runtime-wasmtime-v0.2.0) - 2026-10-06

### Added

- *(site)* add operator documentation and GitHub support links ([#904](https://github.com/isac322/cc-lb/pull/904))

### Other

- [**breaking**] remove legacy compatibility code, fallbacks, and dead schema ([#890](https://github.com/isac322/cc-lb/pull/890))
- *(plugins)* [**breaking**] remove the observability hook plugin slot ([#885](https://github.com/isac322/cc-lb/pull/885))
- *(config)* make database entities the sole runtime source ([#789](https://github.com/isac322/cc-lb/pull/789))
- reduce redundant build work ([#627](https://github.com/isac322/cc-lb/pull/627))

### Breaking

- Remove `PluginCell::version_id`; hot-swap identity is `content_hash` plus `ArcSwap` pointer identity.
- Remove `LoadedPluginSlot::name`; `LoadedPluginSlot::new` now takes `(kind, initial)`. The plugin name lives on `PluginCell::plugin_name`.
- Remove `compile_module`; use `admit_wasm` / `admit_wasm_agnostic` or `WasmtimeRuntime::register_*`.
- Remove the crate-root re-exports `DEFAULT_ALIGN`, `call_filter_hook`, `call_shape_hook`, and `call_observe_hook`; dispatch through `WasmPluginWireDispatch` or `WasmtimeRuntime::call_*`.
- Remove `WasmPluginWireDispatch::call_filter` and `call_shape`; use `call_filter_scoped` / `call_shape_scoped`.
- Remove `impl Default for HostState`; use `HostState::new(memory_max_pages)`.
- Remove `ModuleInspection::primary_schema_hash`; use `hook_fingerprints`.
- Plugin metadata must declare `mode` on every hook (see `cc-lb-plugin-wire`).
- Remove the `SlotKind` alias; use `HookKind`.
- Remove the `WasmtimeRuntime::admit_wasm(kind, bytes)` method; use the free `admit_wasm(engine, linker, kind, bytes, config)` or `WasmtimeRuntime::admit_wasm_agnostic`.

## [0.1.4](https://github.com/isac322/cc-lb/compare/cc-lb-runtime-wasmtime-v0.1.3...cc-lb-runtime-wasmtime-v0.1.4) - 2026-07-15

### Added

- add service-tier pricing support ([#455](https://github.com/isac322/cc-lb/pull/455))

### Other

- fold filter service tier into wire v1 ([#475](https://github.com/isac322/cc-lb/pull/475))
- Add slot-agnostic Plugins dashboard ([#468](https://github.com/isac322/cc-lb/pull/468))
- *(storage)* optimize request event and quota queries ([#466](https://github.com/isac322/cc-lb/pull/466))
- harden reproducible build inputs ([#464](https://github.com/isac322/cc-lb/pull/464))
- *(wasm)* cache compiled modules by content hash to stop redundant cranelift recompilation ([#448](https://github.com/isac322/cc-lb/pull/448))
- reduce allocator churn across quota, prompt-cache, wasmtime, price-catalog, and HTTP paths ([#423](https://github.com/isac322/cc-lb/pull/423))
- consolidate integration-test targets into per-crate harnesses ([#427](https://github.com/isac322/cc-lb/pull/427))

## [0.1.3](https://github.com/isac322/cc-lb/compare/cc-lb-runtime-wasmtime-v0.1.2...cc-lb-runtime-wasmtime-v0.1.3) - 2026-07-12

### Other

- workspace crate reassembly — delete cc-lb-plugin-api & cc-lb-contract, extract cc-lb-domain + 5 SPI/vocab crates (ADR-0008) ([#401](https://github.com/isac322/cc-lb/pull/401))

## [0.1.2](https://github.com/isac322/cc-lb/compare/cc-lb-runtime-wasmtime-v0.1.1...cc-lb-runtime-wasmtime-v0.1.2) - 2026-07-09

### Added

- *(plugin)* add response transform hooks ([#373](https://github.com/isac322/cc-lb/pull/373))
- *(routing)* add v9 subscription-preference cache-loss gate ([#364](https://github.com/isac322/cc-lb/pull/364))
- *(observability)* surface subscription-preference tier + WRH urgency in RoutingTrace ([#324](https://github.com/isac322/cc-lb/pull/324))

### Fixed

- *(routing)* cache-weighted subscription-preference exponential boost — delete cache_affinity from principal chain ([#340](https://github.com/isac322/cc-lb/pull/340)) ([#350](https://github.com/isac322/cc-lb/pull/350))
- *(routing)* key subscription-preference WRH on thread_id instead of request_id ([#322](https://github.com/isac322/cc-lb/pull/322))

### Other

- *(workspace)* Direction Y crate restructure — split cc-lb-core into engine/contract/control ([#317](https://github.com/isac322/cc-lb/pull/317))
- *(routing)* rewrite subscription-preference filter with weighted-rendezvous selection ([#312](https://github.com/isac322/cc-lb/pull/312))

## [0.1.1](https://github.com/isac322/cc-lb/compare/cc-lb-runtime-wasmtime-v0.1.0...cc-lb-runtime-wasmtime-v0.1.1) - 2026-07-04

### Added

- make wasmtime allocation strategy configurable ([#294](https://github.com/isac322/cc-lb/pull/294))
