# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.11.0](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-wire-v0.10.0...cc-lb-plugin-wire-v0.11.0) - 2026-12-30

### Added

- add the Muse (Meta) provider with API-key and subscription upstreams ([#1604](https://github.com/isac322/cc-lb/pull/1604))
- *(xai)* [**breaking**] add Tier 2 tools routing, catalog overlay, Option B quota, sync images, and Filter Wire V4 ([#1476](https://github.com/isac322/cc-lb/pull/1476))

### Other

- Let the subscription filter control Gemini cache affinity and expose host time to Filter V4 ([#1607](https://github.com/isac322/cc-lb/pull/1607))

### Breaking

- Added the exhaustive variants `ProviderFamily::Muse` (`muse`), `WireVersion::V4` and `WireVersion::V5`. The new `v4::FilterRequest` adds `NativeCachePricingProvider::Xai` and `now_unix_millis`. The new `v5::FilterRequest` adds `NativeCachePricingProvider::Muse`; V3 and V4 filters receive `Unknown` for Muse. Existing wire fingerprints are unchanged, so built guests keep working.

## [0.10.0](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-wire-v0.9.0...cc-lb-plugin-wire-v0.10.0) - 2026-12-07

### Added

- *(plugins)* add Shape Wire V3 passthrough and response-transform bypass ([#1462](https://github.com/isac322/cc-lb/pull/1462))
- add the xAI (Grok) provider with API-key and subscription upstreams ([#1444](https://github.com/isac322/cc-lb/pull/1444))
- *(proxy)* add lifecycle observability and plugin parity for provider WebSockets ([#1147](https://github.com/isac322/cc-lb/pull/1147))
- *(router)* add provider-native prompt-cache locality and pricing ([#1152](https://github.com/isac322/cc-lb/pull/1152))
- [**breaking**] add OpenAI and Gemini upstream support ([#1069](https://github.com/isac322/cc-lb/pull/1069))
- [**breaking**] add native OpenAI Responses and Gemini proxy lifecycles ([#969](https://github.com/isac322/cc-lb/pull/969))

### Fixed

- *(plugins)* [**breaking**] isolate router and shape registrations ([#1303](https://github.com/isac322/cc-lb/pull/1303))
- *(engine)* type prompt-cache prefix sizes and reject other-estimator observations ([#925](https://github.com/isac322/cc-lb/pull/925))

### Other

- remove dead code, unused deps, and stale configs (wave 3) ([#1404](https://github.com/isac322/cc-lb/pull/1404))
- *(wasm,admin,engine)* consolidate Wasm to Filter V3/Shape V2 and remove dead code ([#1386](https://github.com/isac322/cc-lb/pull/1386))
- *(ci)* speed up CI, web, and publish-check workflows without reducing coverage ([#1361](https://github.com/isac322/cc-lb/pull/1361))

### Breaking

- Removed the legacy `v1` wire module, V1 schema fingerprints, and unqualified hook entrypoint keys; added `ProviderFamily` (including `xai`), `v2` provider-qualified schemas, `v3::FilterRequest`, and `v3` `ShapeRequest` / `ShapeResponse` / `ResponseTransformDirective`. Rebuild existing guests with provider-qualified `cc_lb.plugin.v2` metadata using Filter V3, Shape V2 or V3, and V2 transform hooks.

## [0.9.0](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-wire-v0.8.0...cc-lb-plugin-wire-v0.9.0) - 2026-10-06

### Added

- *(site)* add operator documentation and GitHub support links ([#904](https://github.com/isac322/cc-lb/pull/904))

### Other

- [**breaking**] remove legacy compatibility code, fallbacks, and dead schema ([#890](https://github.com/isac322/cc-lb/pull/890))
- *(plugins)* [**breaking**] remove the observability hook plugin slot ([#885](https://github.com/isac322/cc-lb/pull/885))
- *(credentials)* remove legacy credential stack ([#778](https://github.com/isac322/cc-lb/pull/778))

### Breaking

- `HookMetadata.mode` is required when deserializing `cc_lb.plugin.v1` metadata; metadata written before the `mode` key existed is rejected. `HookMode` no longer implements `Default`.

## [0.6.1](https://github.com/isac322/cc-lb/compare/cc-lb-plugin-wire-v0.6.0...cc-lb-plugin-wire-v0.6.1) - 2026-07-12

### Other

- workspace crate reassembly — delete cc-lb-plugin-api & cc-lb-contract, extract cc-lb-domain + 5 SPI/vocab crates (ADR-0008) ([#401](https://github.com/isac322/cc-lb/pull/401))
