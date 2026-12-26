# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.0](https://github.com/isac322/cc-lb/compare/cc-lb-pdk-wasmtime-v0.3.0...cc-lb-pdk-wasmtime-v0.4.0) - 2026-12-26

### Added

- add the Muse (Meta) provider with API-key and subscription upstreams ([#1604](https://github.com/isac322/cc-lb/pull/1604))
- *(xai)* [**breaking**] add Tier 2 tools routing, catalog overlay, Option B quota, sync images, and Filter Wire V4 ([#1476](https://github.com/isac322/cc-lb/pull/1476))

### Other

- Let the subscription filter control Gemini cache affinity and expose host time to Filter V4 ([#1607](https://github.com/isac322/cc-lb/pull/1607))

### Added

- Dispatch Filter Wire V5 handlers (`types::v5::FilterRequest`), which identify Muse native cache pricing.

## [0.3.0](https://github.com/isac322/cc-lb/compare/cc-lb-pdk-wasmtime-v0.2.0...cc-lb-pdk-wasmtime-v0.3.0) - 2026-12-07

### Added

- *(plugins)* add Shape Wire V3 passthrough and response-transform bypass ([#1462](https://github.com/isac322/cc-lb/pull/1462))
- add the xAI (Grok) provider with API-key and subscription upstreams ([#1444](https://github.com/isac322/cc-lb/pull/1444))
- *(proxy)* add lifecycle observability and plugin parity for provider WebSockets ([#1147](https://github.com/isac322/cc-lb/pull/1147))
- *(router)* add provider-native prompt-cache locality and pricing ([#1152](https://github.com/isac322/cc-lb/pull/1152))
- [**breaking**] add OpenAI and Gemini upstream support ([#1069](https://github.com/isac322/cc-lb/pull/1069))

### Breaking

- Replaced the re-exported `types` crate with `cc-lb-plugin-wire` `0.10`, removing `cc_lb_pdk_wasmtime::types::v1` and legacy unqualified handler signatures. Existing guests using `types::v1` or unqualified hooks must migrate to provider-qualified `#[handler(...)]` exports (`cc_lb.plugin.v2`) using `types::v3::FilterRequest`, `types::v2` / `types::v3` `ShapeRequest`/`ShapeResponse`, and `types::v2` transform types.

### Other

- *(wasm,admin,engine)* consolidate Wasm to Filter V3/Shape V2 and remove dead code ([#1386](https://github.com/isac322/cc-lb/pull/1386))
- *(build,ci)* optimize Rust workspace compile, test, and image build times ([#1137](https://github.com/isac322/cc-lb/pull/1137))

## [0.2.0](https://github.com/isac322/cc-lb/compare/cc-lb-pdk-wasmtime-v0.1.2...cc-lb-pdk-wasmtime-v0.2.0) - 2026-10-06

### Added

- *(site)* add operator documentation and GitHub support links ([#904](https://github.com/isac322/cc-lb/pull/904))

### Other

- [**breaking**] remove legacy compatibility code, fallbacks, and dead schema ([#890](https://github.com/isac322/cc-lb/pull/890))
- *(plugins)* [**breaking**] remove the observability hook plugin slot ([#885](https://github.com/isac322/cc-lb/pull/885))

### Breaking

- Remove the `WireSchema` derive re-export. Hook wire types get their fingerprints from `cc-lb-plugin-wire`.

## [0.1.2](https://github.com/isac322/cc-lb/compare/cc-lb-pdk-wasmtime-v0.1.1...cc-lb-pdk-wasmtime-v0.1.2) - 2026-07-15

### Added

- add service-tier pricing support ([#455](https://github.com/isac322/cc-lb/pull/455))

### Other

- fold filter service tier into wire v1 ([#475](https://github.com/isac322/cc-lb/pull/475))
- consolidate integration-test targets into per-crate harnesses ([#427](https://github.com/isac322/cc-lb/pull/427))

## [0.1.1](https://github.com/isac322/cc-lb/compare/cc-lb-pdk-wasmtime-v0.1.0...cc-lb-pdk-wasmtime-v0.1.1) - 2026-07-09

### Added

- *(plugin)* add response transform hooks ([#373](https://github.com/isac322/cc-lb/pull/373))
