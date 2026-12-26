# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.0](https://github.com/isac322/cc-lb/compare/cc-lb-pdk-wasmtime-macros-v0.3.0...cc-lb-pdk-wasmtime-macros-v0.4.0) - 2026-12-26

### Added

- add the Muse (Meta) provider with API-key and subscription upstreams ([#1604](https://github.com/isac322/cc-lb/pull/1604))
- *(xai)* [**breaking**] add Tier 2 tools routing, catalog overlay, Option B quota, sync images, and Filter Wire V4 ([#1476](https://github.com/isac322/cc-lb/pull/1476))

### Other

- Let the subscription filter control Gemini cache affinity and expose host time to Filter V4 ([#1607](https://github.com/isac322/cc-lb/pull/1607))

### Added

- `#[handler(...)]` accepts `provider = "muse"`, and `filter` handlers accept `wire = 5`.

## [0.3.0](https://github.com/isac322/cc-lb/compare/cc-lb-pdk-wasmtime-macros-v0.2.0...cc-lb-pdk-wasmtime-macros-v0.3.0) - 2026-12-07

### Added

- *(plugins)* add Shape Wire V3 passthrough and response-transform bypass ([#1462](https://github.com/isac322/cc-lb/pull/1462))
- add the xAI (Grok) provider with API-key and subscription upstreams ([#1444](https://github.com/isac322/cc-lb/pull/1444))
- *(proxy)* add lifecycle observability and plugin parity for provider WebSockets ([#1147](https://github.com/isac322/cc-lb/pull/1147))
- [**breaking**] add OpenAI and Gemini upstream support ([#1069](https://github.com/isac322/cc-lb/pull/1069))

### Other

- remove dead code, unused deps, and stale configs (wave 3) ([#1404](https://github.com/isac322/cc-lb/pull/1404))
- *(wasm,admin,engine)* consolidate Wasm to Filter V3/Shape V2 and remove dead code ([#1386](https://github.com/isac322/cc-lb/pull/1386))

### Breaking

- Removed legacy unqualified macro syntax and `cc_lb.plugin.v1` metadata generation; `#[handler(...)]` requires `provider = "anthropic" | "openai" | "gemini" | "xai"`, rejects duplicate `(hook, provider)` entrypoints, and emits provider-qualified exports with `cc_lb.plugin.v2` metadata (Filter V3, Shape V2 or V3, and V2 transform hooks). Rebuild existing guests accordingly.

## [0.2.0](https://github.com/isac322/cc-lb/compare/cc-lb-pdk-wasmtime-macros-v0.1.2...cc-lb-pdk-wasmtime-macros-v0.2.0) - 2026-10-06

### Added

- *(site)* add operator documentation and GitHub support links ([#904](https://github.com/isac322/cc-lb/pull/904))

### Other

- [**breaking**] remove legacy compatibility code, fallbacks, and dead schema ([#890](https://github.com/isac322/cc-lb/pull/890))
- *(plugins)* [**breaking**] remove the observability hook plugin slot ([#885](https://github.com/isac322/cc-lb/pull/885))
- bump toolchain and dependencies to latest ([#728](https://github.com/isac322/cc-lb/pull/728))
- *(deps)* bump the cargo-workspace group across 1 directory with 18 updates ([#492](https://github.com/isac322/cc-lb/pull/492))

### Breaking

- Remove `#[derive(WireSchema)]`. `cc-lb-plugin-wire` generates the fingerprint of every hook wire type, and `#[cc_lb_plugin]` embeds it.

## [0.1.2](https://github.com/isac322/cc-lb/compare/cc-lb-pdk-wasmtime-macros-v0.1.1...cc-lb-pdk-wasmtime-macros-v0.1.2) - 2026-07-15

### Added

- add service-tier pricing support ([#455](https://github.com/isac322/cc-lb/pull/455))

### Other

- fold filter service tier into wire v1 ([#475](https://github.com/isac322/cc-lb/pull/475))

## [0.1.1](https://github.com/isac322/cc-lb/compare/cc-lb-pdk-wasmtime-macros-v0.1.0...cc-lb-pdk-wasmtime-macros-v0.1.1) - 2026-07-09

### Added

- *(plugin)* add response transform hooks ([#373](https://github.com/isac322/cc-lb/pull/373))
