# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.0](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-conformance-v0.5.0...cc-lb-plugin-conformance-v0.6.0) - 2026-12-26

### Added

- add the Muse (Meta) provider with API-key and subscription upstreams ([#1604](https://github.com/isac322/cc-lb/pull/1604))
- *(xai)* [**breaking**] add Tier 2 tools routing, catalog overlay, Option B quota, sync images, and Filter Wire V4 ([#1476](https://github.com/isac322/cc-lb/pull/1476))

### Other

- Let the subscription filter control Gemini cache affinity and expose host time to Filter V4 ([#1607](https://github.com/isac322/cc-lb/pull/1607))

### Added

- Muse fixtures for every provider-qualified hook, plus `sample_filter_request_v5` and `PluginSession::call_filter_v5` for Filter Wire V5.

## [0.5.0](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-conformance-v0.4.0...cc-lb-plugin-conformance-v0.5.0) - 2026-12-07

### Added

- *(plugins)* add Shape Wire V3 passthrough and response-transform bypass ([#1462](https://github.com/isac322/cc-lb/pull/1462))
- add the xAI (Grok) provider with API-key and subscription upstreams ([#1444](https://github.com/isac322/cc-lb/pull/1444))
- *(router)* add provider-native prompt-cache locality and pricing ([#1152](https://github.com/isac322/cc-lb/pull/1152))
- *(plugins)* add provider-qualified conformance coverage

### Fixed

- *(plugins)* [**breaking**] isolate router and shape registrations ([#1303](https://github.com/isac322/cc-lb/pull/1303))
- *(plugins)* select frame-only Shape hooks for native providers ([#1195](https://github.com/isac322/cc-lb/pull/1195))

### Other

- remove dead code, unused deps, and stale configs (wave 3) ([#1404](https://github.com/isac322/cc-lb/pull/1404))
- *(wasm,admin,engine)* consolidate Wasm to Filter V3/Shape V2 and remove dead code ([#1386](https://github.com/isac322/cc-lb/pull/1386))

### Breaking

- Replace V1 request inputs with Filter Wire V3 and Shape Wire V2/V3 across session calls: `PluginSession::call_filter` now takes `cc_lb_plugin_wire::v3::FilterRequest`, `PluginSession::call_shape` takes `v2::ShapeRequest`, and `PluginSession::call_shape_v3` accepts `v3::ShapeRequest`.
- Upgrade exposed `cc-lb-runtime-wasmtime` types (`ConformanceSuite::with_engine_config` / `HotEngineConfig` and `PluginSession::runtime` / `&WasmtimeRuntime`) from `0.3.0` to `0.4.0`; downstream integrations retaining a direct `cc-lb-runtime-wasmtime` dependency must also upgrade to `0.4`.
- Runtime slot keys exposed by conformance sessions now include `RuntimeSlotRole`; integrations constructing keys must pass `Filter` or `Shape` explicitly.

## [0.4.0](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-conformance-v0.3.0...cc-lb-plugin-conformance-v0.4.0) - 2026-10-31

### Fixed

- *(plugins)* [**breaking**] align public Wasmtime 49 package contracts ([#982](https://github.com/isac322/cc-lb/pull/982))
### Breaking

- Rebuild conformance integrations against `cc-lb-runtime-wasmtime` 0.3.0 and Wasmtime 49: its public APIs expose `HotEngineConfig`, `ModuleInspection`, and `&WasmtimeRuntime`; the latter's engine, linker, admission, and `PluginCell::instance_pre` surfaces carry Wasmtime 49 type identity.

### Changed

- Follow the runtime's removal of the unused Wasmtime global disk-cache feature, eliminating the obsolete zstd dependency graph from conformance consumers.
- Defer native OpenAI and Gemini fixture coverage until a compatible `cc-lb-plugin-wire` release is published.

## [0.3.0](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-conformance-v0.2.4...cc-lb-plugin-conformance-v0.3.0) - 2026-10-06

### Added

- *(site)* add operator documentation and GitHub support links ([#904](https://github.com/isac322/cc-lb/pull/904))

### Other

- [**breaking**] remove legacy compatibility code, fallbacks, and dead schema ([#890](https://github.com/isac322/cc-lb/pull/890))
- *(plugins)* [**breaking**] remove the observability hook plugin slot ([#885](https://github.com/isac322/cc-lb/pull/885))

### Breaking

- Remove `conformance_engine_config` (and its prelude re-export). `ConformanceSuite` now defaults to `HotEngineConfig::default()`, which raises the plugin memory ceiling from 1024 pages (64 MiB) to 2048 pages (128 MiB) to match production.
- Remove the `SlotKind` prelude re-export; the prelude exports `HookKind`, and `PluginSession::kind` returns it.
- Remove `ConformanceSuite::assert_static_admission`; use `inspect` or `assert_recognisable_by_current_host`.

## [0.2.4](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-conformance-v0.2.3...cc-lb-plugin-conformance-v0.2.4) - 2026-07-15

### Added

- add service-tier pricing support ([#455](https://github.com/isac322/cc-lb/pull/455))

### Other

- fold filter service tier into wire v1 ([#475](https://github.com/isac322/cc-lb/pull/475))

## [0.2.3](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-conformance-v0.2.2...cc-lb-plugin-conformance-v0.2.3) - 2026-07-12

### Other

- workspace crate reassembly — delete cc-lb-plugin-api & cc-lb-contract, extract cc-lb-domain + 5 SPI/vocab crates (ADR-0008) ([#401](https://github.com/isac322/cc-lb/pull/401))

## [0.2.2](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-conformance-v0.2.1...cc-lb-plugin-conformance-v0.2.2) - 2026-07-09

### Added

- *(plugin)* add response transform hooks ([#373](https://github.com/isac322/cc-lb/pull/373))
- *(routing)* add v9 subscription-preference cache-loss gate ([#364](https://github.com/isac322/cc-lb/pull/364))

### Fixed

- *(routing)* key subscription-preference WRH on thread_id instead of request_id ([#322](https://github.com/isac322/cc-lb/pull/322))

## [0.2.1](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-conformance-v0.2.0...cc-lb-plugin-conformance-v0.2.1) - 2026-07-04

### Other

- updated the following local packages: cc-lb-runtime-wasmtime
