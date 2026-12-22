---
title: Author a plugin
description: Create a Rust Wasm plugin with metadata, filter or shape hooks, and versioned wire contracts.
slug: docs/plugins/author-guide
---

Create a Rust library crate for `wasm32-unknown-unknown` and depend on the published PDK and wire crates.

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
cc-lb-plugin-wire = "0.10"
cc-lb-pdk-wasmtime = "0.3"
```

> **Server compatibility:** Plugins built with `cc-lb-plugin-wire` `0.10` and `cc-lb-pdk-wasmtime` `0.3` emit `cc_lb.plugin.v2` metadata and use Filter V3/V4 (`wire = 3` or `4`), Shape V2/V3 (`wire = 2` or `3`), and V2 transform hooks. Shape V3 support and matching `WireSchema` fingerprints require a `cc-lb` server built from `master` commit `708dfdf2` or later (or an upcoming server release including it); Filter V4 (`wire = 4`) requires an upcoming server build or release including Filter V4 support (after `708dfdf2`). On other development builds, verify supported hook versions and fingerprints before deploying. If you target `cc-lb-v2.2.1`, follow the [cc-lb-v2.2.1 plugin author guide](https://github.com/isac322/cc-lb/blob/cc-lb-v2.2.1/docs/plugin-author-guide.md) (Wire V1 and `cc_lb.plugin.v1`).

## Declare plugin metadata

The PDK expects one module annotated with `#[cc_lb_plugin(...)]`:

```rust
#![cfg_attr(target_arch = "wasm32", no_std)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use cc_lb_pdk_wasmtime::{cc_lb_plugin, handler};
use cc_lb_plugin_wire::v2::{FilterResponse, PerCandidateReason};
use cc_lb_plugin_wire::v3::FilterRequest;

#[cc_lb_plugin(
    name = "accept-all",
    version = "0.1.0",
    description = "Accepts every upstream candidate.",
    usage = "Use as a smoke-test router filter.",
)]
mod accept_all {
    use super::*;

    #[handler(
        filter,
        provider = "anthropic",
        wire = 3,
        description = "Accepts all candidates without modification.",
        usage = "Attach to a router filter chain for baseline validation.",
    )]
    pub fn filter(req: FilterRequest) -> FilterResponse {
        let results = req
            .candidates
            .into_vec()
            .into_iter()
            .map(|candidate| PerCandidateReason {
                upstream_id: candidate.upstream_id,
                decision: Box::from("accept"),
                reason: Box::from(""),
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        FilterResponse { results }
    }
}
```

Required top-level metadata is `name`, `version`, `description`, `usage`, and `hooks`. Each hook declares its wire version and operator-facing description.

All plugins use the `cc_lb.plugin.v2` metadata section with provider-qualified hook keys.

## Choose a slot

A `filter` hook returns a decision for each upstream candidate. The host keeps
a candidate only when its `decision` is `"accept"`; every candidate absent from
`results` is rejected, so an empty `results` rejects the whole set. A `shape`
hook changes the outgoing request. Provider-qualified response, SSE, and
Realtime/Live transformations are independent optional hooks; omit those
hooks when the plugin does not need them.

## Choose a wire version

Wire versions are independent per hook slot. `cc_lb_plugin_wire::schema::host_supported_versions` defines the host admission matrix:

| Hook | Host-supported wire versions |
| --- | --- |
| `filter` | `v3`, `v4`, `v5` |
| `shape` | `v2`, `v3` |
| `transform_response` | `v2` |
| `transform_sse_event` | `v2` |
| `transform_realtime_frame` | `v2` |
| `shape_envelope_gemini` | `v2` |

Every handler requires `provider = "anthropic"`, `provider = "openai"`, `provider = "gemini"`, `provider = "xai"`, or `provider = "muse"`. `filter` supports `wire = 3`, `wire = 4` (`v4::FilterRequest` adds `NativeCachePricingProvider::Xai`), or `wire = 5` (`v5::FilterRequest` adds `NativeCachePricingProvider::Muse`); `shape` supports `wire = 2` or `wire = 3` (`v3::ShapeResponse` adds `Passthrough` and `ResponseTransformDirective::Bypass`); `transform_response`, `transform_sse_event`, `transform_realtime_frame`, and `shape_envelope_gemini` use `wire = 2`. `shape_envelope_gemini` is Gemini-only (`provider = "gemini"`) and requires a declared Gemini `shape` hook.

## Build and upload

> Upload requires a `cc-lb` server supporting `cc_lb.plugin.v2` metadata, Filter V3/V4, Shape V2/V3, and matching `WireSchema` fingerprints (Filter V3 and Shape V2/V3 require `master` commit `708dfdf2` or later; Filter V4 requires a server build or release including Filter V4 support after `708dfdf2`; on earlier builds verify supported hook versions and fingerprints first). Servers tagged `cc-lb-v2.2.1` or earlier enforce V1 and reject these uploads.

```bash
cargo build --release --target wasm32-unknown-unknown
curl -X POST http://[::1]:9090/admin/v1/plugins/wasm \
  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
  -F "original_filename=plugin.wasm" \
  -F "bytes=@target/wasm32-unknown-unknown/release/plugin.wasm"
```

The host validates imports, required exports, metadata, wire versions, schema fingerprints, and an upload-time runtime probe before dispatch. Uploading the same name and SHA is idempotent. Replacing an existing name may require an explicit confirmation when the new version is not higher.
