# cc-lb Plugin Author Guide

This guide describes the current wasmtime plugin contract for cc-lb plugin
authors. It covers the published crates, metadata requirements, per-hook wire
versioning, layout fingerprints, upload admission, and conformance testing.

The focused crate READMEs are also useful while building plugins:

- [`cc-lb-plugin-wire`](../crates/cc-lb-plugin-wire/README.md)
- [`cc-lb-pdk-wasmtime`](../crates/cc-lb-pdk-wasmtime/README.md)
- [`cc-lb-pdk-wasmtime-macros`](../crates/cc-lb-pdk-wasmtime-macros/README.md)
- [`cc-lb-plugin-conformance`](../crates/cc-lb-plugin-conformance/README.md)

## Contents

1. [Runtime model](#runtime-model)
2. [Quick Start](#quick-start)
3. [Authoring a Plugin](#authoring-a-plugin)
4. [Provider-qualified handlers](#provider-qualified-handlers)
5. [Hook Contracts](#hook-contracts)
6. [Metadata Contract](#metadata-contract)
7. [Wire Versioning](#wire-versioning)
8. [Layout Fingerprint (`WireSchema`)](#layout-fingerprint-wireschema)
9. [Runtime Probe (`admit_wasm`)](#runtime-probe-admit_wasm)
10. [Building the Wasm](#building-the-wasm)
11. [Uploading](#uploading)
12. [Conformance Test](#conformance-test)
13. [Wire Version Bump Policy](#wire-version-bump-policy)

## Runtime model

The host loads each plugin under a single wasmtime engine configured
with `signals_based_traps`, Wasmtime epoch interruption, and request-path
timeout/backpressure controls. Every hook call (including upload-time
admission probes and hot-path dispatch) enforces a per-call timeout
configured by `[runtime.wasmtime] execution_timeout_ms` (default `1000`
ms, valid range `10..=30000` ms; deadline is `ceil(timeout_ms / 10) + 1`
10 ms ticks, yielding `ceil(timeout_ms / 10) * 10` to `+10 ms` nominal
preemption depending on ticker phase plus OS scheduling delay) to preempt
runaway or infinite-loop guests. Local execution defaults to on-demand allocation; each hook call
gets a fresh `Store` with `StoreLimits` derived from
`runtime.wasmtime.memory_max_pages`, and the runtime holds a
process-wide store budget derived from `pool_total_core_instances` so
on-demand execution cannot instantiate unbounded concurrent stores.
Operators that need Wasmtime's pooling allocator can opt in with
`[runtime.wasmtime] allocation_strategy = "pooling"` and tune the
reservation/guard/pool totals in the same section.

By default, `runtime.wasmtime.shape_origin_policy` is
`"selected_upstream_origin"`, which rejects any shaped URL whose origin
differs from the selected upstream's `base_url` unless the operator
explicitly opts into `"unrestricted"`. Within the allowed origin, the plugin
chooses the upstream path and method; cc-lb does not check them against the
client's operation, so install only plugins you trust. Both router filter and request
shaping paths fail closed: plugin traps, epoch timeouts, runtime errors,
or invalid filter outputs return HTTP `502` without dispatching upstream
or falling back to raw passthrough, and Wasmtime store/instance pool
saturation returns HTTP `503` with `Retry-After: 1`.

A plugin that cannot be loaded also fails closed, for example when it was built
for cc-lb 2.x. In the router chain it blocks every request of that principal. In
the shape slot it blocks the providers it declares, or every provider when cc-lb
cannot read the declaration. These requests return `502` and nothing is sent
upstream. The server log names the plugin and the reason. To recover, upload a
working build with the same name and a higher version, or detach the plugin.

Response hooks behave differently. If `transform_response` fails, the client
receives the original provider response. If `transform_sse_event` fails, the
stream ends with an error event and the failing event is not sent. Do not rely
on `transform_response` alone to keep data from clients.

## Quick Start

Create a Rust library crate that builds to `wasm32-unknown-unknown`:

A plugin upload travels through three gates before any user request
can reach it:

1. **`inspect_wasm` (host)** — walks raw `.wasm` bytes with
   `wasmparser`. Enforces imports allow-list (no host imports
   accepted), required exports per slot kind, and 32-byte BLAKE3
   schema hash custom section.
2. **`Engine::precompile_module` + `Module::deserialize`** —
   in-process compile (no .cwasm trust-boundary crossing).
3. **`Linker::instantiate_pre`** — produce reusable `InstancePre`
   for hot-path dispatch.

`Cargo.toml`:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
cc-lb-plugin-wire = "0.11"
cc-lb-pdk-wasmtime = "0.4"
```

> **Server compatibility:** These plugins emit `cc_lb.plugin.v2` metadata and
> require cc-lb 3.0.0 or later. `cc-lb-plugin-wire` 0.11 and
> `cc-lb-pdk-wasmtime` 0.4 build Filter V3, V4 and V5, Shape V2/V3
> (`wire = 2` or `3`) and V2 transform hooks for every provider, including
> `muse`. Filter V3 plugins built with 0.10 and 0.3 keep working; Filter V4 and
> V5 and the `muse` provider need 0.11 and 0.4. cc-lb 2.x accepts only
> `cc_lb.plugin.v1` plugins; for those, follow the
> [cc-lb-v2.2.1 plugin author guide](https://github.com/isac322/cc-lb/blob/cc-lb-v2.2.1/docs/plugin-author-guide.md).
>
> Every plugin crate must start with
> `#![cfg_attr(target_arch = "wasm32", no_std)]`, because the PDK supplies the
> panic handler for wasm32.

Minimal Anthropic filter plugin:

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

Build it:

```bash
cargo build --release --target wasm32-unknown-unknown
```

## Authoring a Plugin

The PDK expects one inline module annotated with `#[cc_lb_plugin(...)]`.
Handlers live inside that module and are annotated with `#[handler(...)]`.

Required plugin metadata:

- `name`: stable plugin identity; uploading the same name again replaces the plugin.
- `version`: plugin package or artifact version.
- `description`: short operator-facing summary.
- `usage`: operator-facing deployment guidance.

The macro emits allocator exports, provider-qualified hook exports, one schema
custom section per distinct hook/wire version, and the `cc_lb.plugin.v2`
metadata section.

### Provider-qualified handlers

Every handler requires `provider = "anthropic"`, `provider = "openai"`,
`provider = "gemini"`, `provider = "xai"`, or `provider = "muse"`. The attribute selects the export;
Rust function names remain author-controlled.
For example, this complete plugin exports request shaping for Anthropic and
OpenAI without claiming any response-transform or Gemini capability:

```rust
#![cfg_attr(target_arch = "wasm32", no_std)]

extern crate alloc;

use alloc::{format, string::String};
use cc_lb_pdk_wasmtime::{cc_lb_plugin, handler};
use cc_lb_plugin_wire::v2::{ShapeRequest, ShapeResponse};
#[cc_lb_plugin(
    name = "provider-request-shaper",
    version = "0.1.0",
    description = "Routes Anthropic and OpenAI HTTP requests to their API hosts.",
    usage = "Attach to a shape slot; response bodies remain unchanged.",
)]
mod provider_request_shaper {
    use super::*;

    #[handler(
        shape,
        provider = "anthropic",
        wire = 2,
        description = "Builds Anthropic requests.",
        usage = "Use for Anthropic upstreams.",
    )]
    pub fn anthropic_request(req: ShapeRequest) -> ShapeResponse {
        shape_at("https://api.anthropic.com", req)
    }

    #[handler(
        shape,
        provider = "openai",
        wire = 2,
        description = "Builds OpenAI HTTP requests.",
        usage = "Use for OpenAI upstreams.",
    )]
    pub fn openai_request(req: ShapeRequest) -> ShapeResponse {
        // OpenAI OAuth (Codex) uses `{base}/responses`, not `{base}/v1/responses`.
        shape_at("https://chatgpt.com/backend-api/codex", req)
    }

    fn shape_at(base: &str, req: ShapeRequest) -> ShapeResponse {
        let suffix = if base.contains("chatgpt.com/backend-api/codex") && &*req.path == "/v1/responses" {
            "/responses"
        } else {
            &*req.path
        };
        let mut url: String = format!("{base}{suffix}");
        if let Some(query) = req.query.as_deref().filter(|query| !query.is_empty()) {
            url.push('?');
            url.push_str(query);
        }
        ShapeResponse {
            url: url.into_boxed_str(),
            method: req.method,
            headers: req.headers,
            body: req.body,
        }
    }
}
```

The generated exports are `cc_lb_shape_anthropic` and `cc_lb_shape_openai`;
metadata keys use the matching hook/provider form, such as `shape_anthropic`
and `shape_openai`. Filter handlers support `wire = 3` (`v3::FilterRequest` with
native cache pricing context and `v2::FilterResponse`, where xAI and Muse map to
`v3::NativeCachePricingProvider::Unknown`), `wire = 4` (`v4::FilterRequest`, adding
`v4::NativeCachePricingProvider::Xai` and `now_unix_millis`; Muse still maps to `Unknown`), and `wire = 5`
(`v5::FilterRequest`, adding `v5::NativeCachePricingProvider::Muse`). Shape handlers support
both `wire = 2` (`v2::ShapeRequest` → `v2::ShapeResponse`) and `wire = 3`
(`v3::ShapeRequest` → `v3::ShapeResponse::{Passthrough, Shaped { url, method, headers, body: Option<Box<[u8]>>, response_transform }}`
with `v3::ResponseTransformDirective::{Default, Bypass}`, letting plugins avoid
copying unchanged request bodies or bypass response/SSE hooks per request).
For OpenAI OAuth Chat `n > 1` fan-out that merges multiple successful upstream
attempts into a single `ChatCompletions` response (buffered JSON or streamed
SSE), `Bypass` takes effect only when every merged attempt returned `Bypass`
(mixed `Default` and `Bypass` attempts retain `Default` across the merged
response; if a single attempt replaces the response with an error, that attempt's
directive applies).
Buffered-response, SSE, Realtime/Live frame, and Gemini envelope handlers use
`wire = 2` (`v2::*` request types carrying `Upstream` and `UpstreamIdentity`).
For Gemini OAuth Code Assist requests, a provider-qualified shape plugin may
also declare `shape_envelope_gemini` with `provider = "gemini"` and `wire = 2`.
The host invokes this optional export after native Code Assist wrapping and
before credentials are applied. It may replace the envelope body or headers, but
never the host; missing export means no envelope call.
Principal claims (`principal.claims`) carry a deterministic key-value projection
of the plugin chain entry's JSON `config` object (UTF-8 bytes for scalar string,
number, boolean, and null values, and canonical sorted-key JSON bytes for arrays
and nested objects; keys sorted lexicographically). Non-object configs project as
empty. Plugins still must not infer identity claims from the principal id or
credential headers.

Each provider/hook combination is optional. Omit unsupported hooks instead of
writing placeholder no-ops. Without a request hook, the host uses the selected
upstream's native request dialect; independent buffered-response, SSE, or
Realtime/Live frame hooks can still run. Without a response hook, that response
passes through without a guest call. OpenAI and xAI Responses WebSocket turns use their provider shape hook for each `response.create` frame. The shaped body is sent
upstream; the shaped URL and
method are ignored because the host owns the WebSocket connection. Shaped
headers are applied when the provider connection opens when possible. The
OpenAI/xAI SSE-event hook also receives each upstream WebSocket frame as an SSE
event whose `data` is the frame JSON and whose event name is the frame's
`type`; `Unchanged`, `Replace`, and `Drop` map to unchanged, replacement, and
dropped WebSocket frames. Buffered-response transforms do not apply to frames.
Both router filter and `response.create` shape failures fail closed: plugin
traps, epoch timeouts, runtime errors, or invalid outputs emit a WebSocket
error event (`503` `overloaded_error` on pool saturation, `502` `api_error`
otherwise) and terminate that turn without forwarding the raw unshaped frame.
SSE transform failures also emit a WebSocket error event and terminate that
turn.

### Realtime and Live frame transforms

Provider-qualified `transform_realtime_frame` handlers use wire version 2 and
receive `v2::TransformRealtimeFrameRequest`. The request identifies the provider
upstream, principal, direction (`setup`, `client_to_provider`, or
`provider_to_client`), payload kind (`json`, `text`, or `binary`), and raw
payload bytes. A handler returns `Unchanged`, `Replace { kind, payload }`, or
`Drop`. The host owns the WebSocket URL, method, credentials, and connection;
the hook can only transform or drop individual frames. Setup and every data
frame are transformed independently, so the host never buffers a whole
session. Invalid replacement encoding or a hook error terminates the relay
with a proxy error.

An active frame hook alone is sufficient for a provider-qualified Shape plugin.
It is selected only for its declared provider; absent and `mode: noop` frame
hooks do not install a transform. No request, buffered-response, or SSE handler
is required.

For Gemini OAuth, Code Assist wrapping is removed before a custom buffered
response hook runs, including `streamGenerateContent` JSON-array responses.

OpenAI audio endpoints also stream non-JSON output without a request `stream`
flag. They relay chunks immediately without buffering or invoking an installed
`transform_response` hook. JSON audio responses (`application/json` or `+json`)
retain the ordinary buffered response behavior and invoke the hook when installed.

## Hook Contracts

cc-lb supports two plugin slot kinds. A wasm artifact may implement one or more hooks; upload registers the artifact for every slot whose hook it exports.

| Slot | Exports | Request type | Response type | Use |
|---|---|---|---|---|
| `filter` | `cc_lb_filter_{anthropic,openai,gemini}` | `v3::FilterRequest` or `v4::FilterRequest` | `v2::FilterResponse` | Keep or reject upstream candidates. |
| `filter` (xAI) | `cc_lb_filter_xai` | `v3::FilterRequest` or `v4::FilterRequest` | `v2::FilterResponse` | Keep or reject xAI upstream candidates (`wire = 4` distinguishes `NativeCachePricingProvider::Xai`). |
| `filter` (Muse) | `cc_lb_filter_muse` | `v3::FilterRequest`, `v4::FilterRequest`, or `v5::FilterRequest` | `v2::FilterResponse` | Keep or reject Muse upstream candidates (`wire = 5` distinguishes `NativeCachePricingProvider::Muse`). |
| `shape` | `cc_lb_{shape,transform_response,transform_sse_event,transform_realtime_frame}_{anthropic,openai,gemini}`<br>`cc_lb_shape_envelope_gemini` | `v2::ShapeRequest` or `v3::ShapeRequest`<br>`v2::TransformResponseRequest`<br>`v2::TransformSseEventRequest`<br>`v2::TransformRealtimeFrameRequest`<br>`v2::ShapeEnvelopeGeminiRequest` | `v2::ShapeResponse` or `v3::ShapeResponse`<br>`v2::TransformResponseResult`<br>`v2::TransformSseEventResult`<br>`v2::TransformRealtimeFrameResult`<br>`v2::ShapeEnvelopeGeminiResponse` | Provider-specific request, response, streaming, and frame processing (`wire = 3` adds `Passthrough` and `ResponseTransformDirective::Bypass`). |

Use `provider = "xai"` (`ProviderFamily::Xai`) for xAI shape hooks: `cc_lb_shape_xai`, `cc_lb_transform_response_xai`, `cc_lb_transform_sse_event_xai`, and `cc_lb_transform_realtime_frame_xai`. The family uses the same per-hook wire versions (`wire = 2` or `wire = 3` for `shape`; `wire = 2` for response/SSE/frame hooks). xAI Responses WebSocket turns run `cc_lb_shape_xai` and `cc_lb_transform_sse_event_xai` using the same contract as OpenAI Responses WebSockets, while `cc_lb_transform_realtime_frame_xai` is reserved for future xAI Realtime support.

Use `provider = "muse"` (`ProviderFamily::Muse`) for Muse shape hooks: `cc_lb_shape_muse`, `cc_lb_transform_response_muse`, `cc_lb_transform_sse_event_muse`, and `cc_lb_transform_realtime_frame_muse`, with the same per-hook wire versions as xAI. Requests carry `Upstream::OpenaiDirect` and `UpstreamIdentity::provider = "muse"`. Muse serves both Anthropic and OpenAI formats, so check the request path: `/v1/messages` bodies and events use the Anthropic format, and `/v1/responses` and `/v1/chat/completions` use the OpenAI format. Muse has no Responses WebSocket; the frame hook runs for its speech recognition and voice WebSockets, after the host removes the client's `authorization` object from the first frame. Do not add or change Muse Code client identity headers (`user-agent`, `x-client-id`, `x-tbh-*`): Meta uses them to restrict subscription credentials.

V4 and V5 filters receive `now_unix_millis: u64`, the host's time in milliseconds
since the Unix epoch. All filters in one routing decision use the same
timestamp. The host takes a fresh timestamp for failover routing. Use this
field for deadline and freshness checks; client headers, query parameters,
and bodies do not set it. V3 does not carry a decision timestamp.

Before encoding V3/V4/V5 filter (`v3::FilterRequest` / `v4::FilterRequest` / `v5::FilterRequest`) and V2/V3 shape (`v2::ShapeRequest` / `v3::ShapeRequest`)
requests, the host removes:

- Query segments whose parameter name is `key`, case-insensitively (other
  segments retain their order and encoding; names are not percent-decoded; an
  absent query stays absent and an all-`key` query becomes an empty string).
- Host/provider credential headers (`authorization`, `x-api-key`,
  `x-goog-api-key`, `api-key`, `x-openai-actor-authorization`, `host`,
  `proxy-authorization`).
- Ingress reverse-proxy, CDN, and tunnel header families (`cf-*`,
  `x-forwarded-*`, `x-envoy-*`, `cdn-loop`, `forwarded`, `x-real-ip`,
  `true-client-ip`) — filter and shape hooks receive these headers as absent
  and must not depend on downstream forwarding metadata.
- Cookies: when `cookie_redaction = true`, the host omits every `Cookie` header
  entirely. When `cookie_redaction = false` (default), non-Access cookies stay
  visible to hooks while Cloudflare Access session cookies (`CF_Authorization`,
  `CF_AppSession`, matched case-insensitively per cookie crumb) are stripped
  from each `Cookie` value, and a `Cookie` header whose crumbs were all removed
  is omitted.

Ingress sanitization leaves outbound headers returned by a V2/V3 shape hook intact
(for example, `CF-Access-Client-Id` / `CF-Access-Client-Secret` for a Cloudflare
Access-protected upstream gateway), while shape output filtering (hop-by-hop
headers, `host`, `content-length`, and host-owned provider credential headers),
upstream signer header rules, and outbound transport header rules (for example,
WebSocket connection handshake headers such as `Sec-WebSocket-Protocol`,
`Sec-WebSocket-Key`, `Sec-WebSocket-Version`, and `Sec-WebSocket-Extensions` on
the Responses WebSocket builder) still apply.

Filter example:

```rust
use alloc::boxed::Box;
use alloc::vec::Vec;
use cc_lb_plugin_wire::v2::{FilterResponse, PerCandidateReason};
use cc_lb_plugin_wire::v3::FilterRequest;

#[handler(
    filter,
    provider = "anthropic",
    wire = 3,
    description = "Rejects candidates without observed cache state.",
    usage = "Attach before fallback filters in router chains.",
)]
pub fn filter(req: FilterRequest) -> FilterResponse {
    let results = req
        .candidates
        .into_vec()
        .into_iter()
        .map(|candidate| PerCandidateReason {
            upstream_id: candidate.upstream_id,
            decision: if candidate.observed_at_unix_secs > 0 {
                Box::from("accept")
            } else {
                Box::from("reject")
            },
            reason: Box::from("cache-observation-required"),
        })
        .collect::<Vec<_>>()
        .into_boxed_slice();

    FilterResponse { results }
}
```

The host keeps a candidate only when `decision` is `"accept"`. Every other
candidate is dropped, whether the plugin rejects it or leaves it out of
`results`, so an empty `results` rejects the whole candidate set. The host
writes each non-empty `reason` to the router audit log as `{upstream_id}:
{reason}`; pass an empty string when the decision needs no explanation.

Shape example:

Provider-qualified handlers are independent: implement only the `(hook, provider)`
combinations your plugin supports, and omit unused request or response hooks.

When a request asks for streaming and the upstream returns a finite non-SSE JSON
body (`application/json` or `+json`, including chunked JSON without `Content-Length`),
the host buffers the complete body within the configured response cap and calls
the installed buffered response-transform hook once. A body over the cap becomes
a 502 response without invoking the hook. SSE responses (`text/event-stream`) use
the SSE event-transform hook. Non-SSE binary or non-JSON streaming responses
(`audio/*`, `application/octet-stream`, etc.) relay chunks immediately without
buffering or invoking the buffered hook; responses without a buffered hook also
relay as streams.
Buffered `transform_response` hooks run only on semantic JSON bodies
(`application/json` or `+json`) and Gemini OAuth envelopes. Other non-JSON bodies
skip the buffered hook on both streaming and non-streaming routes.

Prompt-cache identity is computed before shaping. For a deterministic shape plugin,
the shaped request must preserve the provider-effective cached prefix for the
modeled upstream. For Anthropic API-key/OAuth upstreams on
`https://api.anthropic.com` with the default port and no userinfo, the first exact
`system[0]` billing-header attribution block is ignored for cache identity even
when a shape plugin is configured. Do not copy that ignored attribution into
other cached content or redirect the route to a custom provider; configure and
model the actual provider upstream.

Here is an example of a complete shape plugin that shapes requests and provides explicit no-op handlers for response transformation:

```rust
#![cfg_attr(target_arch = "wasm32", no_std)]

extern crate alloc;

use alloc::{boxed::Box, format};
use cc_lb_pdk_wasmtime::{cc_lb_plugin, handler};
use cc_lb_plugin_wire::v2::{
    ShapeRequest, ShapeResponse,
    TransformResponseRequest, TransformResponseResult,
    TransformSseEventRequest, TransformSseEventResult,
};

#[cc_lb_plugin(
    name = "request-only-shaper",
    version = "0.1.0",
    description = "Shapes requests and passes responses through unchanged.",
    usage = "Attach to shape slots.",
)]
mod request_only_shaper {
    use super::*;

    #[handler(
        shape,
        provider = "anthropic",
        wire = 2,
        description = "Builds the upstream request.",
        usage = "Attach to shape slots.",
    )]
    pub fn shape(req: ShapeRequest) -> ShapeResponse {
        ShapeResponse {
            url: Box::from(format!("https://api.anthropic.com{}", req.path)),
            method: req.method,
            headers: req.headers,
            body: req.body,
        }
    }

    #[handler(
        transform_response,
        provider = "anthropic",
        wire = 2,
        description = "No-op buffered response transform.",
        usage = "Skips buffered response calls at dispatch time.",
    )]
    pub fn transform_response(_req: TransformResponseRequest) -> TransformResponseResult {
        TransformResponseResult::Unchanged
    }

    #[handler(
        transform_sse_event,
        provider = "anthropic",
        wire = 2,
        description = "No-op SSE event transform.",
        usage = "Skips SSE calls at dispatch time.",
    )]
    pub fn transform_sse_event(_req: TransformSseEventRequest) -> TransformSseEventResult {
        TransformSseEventResult::Unchanged
    }
}
```

## Metadata Contract

Plugin and per-hook metadata is required. All modules emit the
`cc_lb.plugin.v2` custom section with provider-qualified hook keys. The host
rejects uploads when the section is absent, malformed, incomplete, or contains
an unknown or unqualified hook key.

Required top-level fields:

- `name`
- `version`
- `description`
- `usage`
- `hooks`

Required per-hook fields:

- `wire_version`
- `description`
- `usage`
- `mode`

Upload rejection names relevant to plugin authors include:

- `missing_part`: a required multipart field is absent.
- `invalid_wasm_magic`: uploaded bytes do not start with the wasm magic.
- `invalid_wasm_length`: uploaded bytes are too short to be wasm.
- `wasm_too_large`: the wasm exceeds the 32 MiB upload limit.
- `invalid_wasm`: wasmtime admission rejected exports, metadata, wire versions,
  fingerprints, imports, or the runtime probe.

## Wire Versioning

Wire versions are independent per hook. The plugin declares the version on each
handler:

```rust
use alloc::boxed::Box;
use alloc::vec::Vec;
use cc_lb_plugin_wire::v2::{FilterResponse, PerCandidateReason};
use cc_lb_plugin_wire::v3::FilterRequest;

#[handler(
    filter,
    provider = "anthropic",
    wire = 3,
    description = "Filters candidates.",
    usage = "Attach to router filter chains.",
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
```

The filter example under [Hook Contracts](#hook-contracts) shows a complete
handler. `service_tier` is the optional tier requested in the inbound request
body; a pre-request filter cannot observe the tier ultimately reported by an
upstream response.

The host exposes its supported versions through
`cc_lb_plugin_wire::schema::host_supported_versions`:

| Hook | Host-supported wire versions |
| --- | --- |
| `filter` | `v3`, `v4`, `v5` |
| `shape` | `v2`, `v3` |
| `transform_response` | `v2` |
| `transform_sse_event` | `v2` |
| `transform_realtime_frame` | `v2` |
| `shape_envelope_gemini` | `v2` |

All hooks require provider-qualified metadata in `cc_lb.plugin.v2` (`filter` uses `wire = 3`, `wire = 4`, or `wire = 5`; `shape` uses `wire = 2` or `wire = 3`; buffered-response, SSE, Realtime/Live frame, and `shape_envelope_gemini` hooks use `wire = 2`). `shape_envelope_gemini` is Gemini-only and requires a declared Gemini `shape` hook.

Admission rejects a plugin when the declared hook version is not in the host's
supported list. This rejection happens before the plugin is persisted into a
chain or called on user traffic.

## Layout Fingerprint (`WireSchema`)

Each hook wire type carries a layout fingerprint. `cc-lb-plugin-wire` builds a
canonical descriptor string from the type name, fields, variants, and field
types, and embeds `BLAKE3(descriptor)` as a 32-byte fingerprint.
`#[cc_lb_plugin]` embeds the fingerprint of each handler's request type in the
plugin.

Plugin authors do not edit schema tags or manual hashes. A field edit naturally
changes the descriptor and the embedded fingerprint. During admission, the host
compares the plugin's embedded fingerprint with the current host fingerprint for
the requested hook and wire version. Mismatches are rejected as `invalid_wasm`.

## Runtime Probe (`admit_wasm`)

Static metadata and fingerprints do not catch every integration bug. The host
therefore runs `admit_wasm` for uploads, which compiles the module and executes
a canonical sample payload for each declared hook and wire version. Filter
probes use a request in the declared version with `service_tier = Some("priority")` and explicit
provider-native pricing context.

The runtime probe catches issues such as:

- missing allocator exports
- mismatched `cc_lb_alloc` or `cc_lb_free` behavior
- guest encoding mistakes
- hook export traps
- response buffers that cannot be decoded as the expected rkyv type

The probe runs before the upload is accepted for dispatch.

## Building the Wasm

Install the target once in your development environment:

```bash
rustup target add wasm32-unknown-unknown
```

Build the plugin artifact:

```bash
cargo build --release --target wasm32-unknown-unknown
```

The artifact is usually under:

```text
target/wasm32-unknown-unknown/release/<crate_name>.wasm
```

## Uploading

> A plugin built for cc-lb 2.x is rejected with `invalid_wasm`. If one is still
> attached after an upgrade, requests from the principals that use it fail with
> `502` until you upload a rebuilt plugin with the same `name` and a higher
> `version`. The upload replaces the old plugin wherever it is attached.
> cc-lb 2.x rejects the rebuilt plugin, so upload it after the upgrade.
>
> A replacement must keep every slot in which the plugin is attached. Otherwise
> the upload returns `409` `wasm_upload_conflict`.

Upload through the admin API:

```bash
curl -sS -X POST \
  -H "Authorization: Bearer $CC_LB_ADMIN_TOKEN" \
  -F "bytes=@target/wasm32-unknown-unknown/release/my_plugin.wasm" \
  -F "original_filename=my-plugin.wasm" \
  "http://localhost:$ADMIN_PORT/admin/v1/plugins/wasm"
```

Successful upload responses include:

```json
{
  "sha256_hex": "...",
  "id": "...",
  "size_bytes": 12345,
  "original_filename": "my-plugin.wasm",
  "revision": 1,
  "idempotent": false
}
```

The registry list endpoint surfaces the persisted author metadata, including
`description`, `usage`, and `hook_metadata`:

```json
{
  "entries": [
    {
      "id": "...",
      "sha256_hex": "...",
      "name": "my-plugin",
      "description": "Accepts every upstream candidate.",
      "usage": "Use as a smoke-test router filter.",
      "hook_metadata": {
        "filter_anthropic": {
          "wire_version": 3,
          "description": "Accepts all candidates without modification.",
          "usage": "Attach to a router filter chain for baseline validation.",
          "mode": "active"
        }
      }
    }
  ]
}
```

## Conformance Test

Add the conformance harness as a dev-dependency:

```toml
[dev-dependencies]
cc-lb-plugin-conformance = "0.6"
```

Use `ConformanceSuite::from_wasm` when the artifact exports one hook:

```rust
use cc_lb_plugin_conformance::ConformanceSuite;

fn wasm_bytes() -> Vec<u8> {
    std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/target/wasm32-unknown-unknown/release/my_plugin.wasm"
    ))
    .expect("build plugin wasm first")
}

#[test]
fn plugin_is_recognisable_by_current_host() {
    let wasm = wasm_bytes();
    ConformanceSuite::from_wasm(&wasm)
        .with_plugin_name("my-plugin")
        .assert_recognisable_by_current_host();
}

#[test]
fn plugin_passes_boundary_smoke() {
    let wasm = wasm_bytes();
    ConformanceSuite::from_wasm(&wasm)
        .with_plugin_name("my-plugin")
        .run();
}
```

`assert_recognisable_by_current_host()` is the admission gate. It proves the
current host can inspect, compile, fingerprint-check, and probe the plugin.

`run()` builds a live runtime session and performs ABI round-trips using a
canonical payload for each hook's declared wire version. Provider-selected suites use the provider-native fixture
for each selected hook. It proves the boundary works; it does not replace
semantic tests for your plugin's routing or shaping behavior.

### Provider-qualified conformance workflow

Use the same conformance harness for each provider you support. Select
`ProviderFamily::Anthropic`, `ProviderFamily::Openai`, `ProviderFamily::Gemini`,
`ProviderFamily::Xai`, or `ProviderFamily::Muse` on the suite builder, then run the admission check
and boundary smoke. The selected provider resolves only that provider's
qualified exports.

For example, a shape-slot test can select OpenAI explicitly:

```rust
use cc_lb_plugin_conformance::prelude::*;

let suite = ConformanceSuite::for_shape_provider(&wasm, ProviderFamily::Openai);
suite.run();
```

Use `for_filter_provider` for a filter slot, or use `with_provider` after
`for_filter` or `for_shape`. The prelude exports provider fixture builders for
OpenAI Responses and Chat Completions, Gemini `generateContent` and
`streamGenerateContent`, and the V2/V3 request and result types.

Frame-only Shape plugins use the same provider-selected constructor. The
boundary smoke invokes active V2 frame hooks. For semantic tests, pass
`sample_transform_realtime_frame_request_v2(provider)` to
`session.call_transform_realtime_frame` and assert the decoded `Unchanged`,
`Replace`, or `Drop` result. The fixture contains the provider's WebSocket path
and synthetic upstream identity; its direction and payload can be changed.

Conforming hooks use host-supported wire versions from the admission matrix:

- Filter fixtures support `v3::FilterRequest` (`wire = 3`, `sample_filter_request_v3`, `sample_filter_request`), `v4::FilterRequest` (`wire = 4`, `sample_filter_request_v4`, preserving `NativeCachePricingProvider::Xai`), and `v5::FilterRequest` (`wire = 5`, `sample_filter_request_v5`, preserving `NativeCachePricingProvider::Muse`) with provider-appropriate candidates and native cache pricing context. The V4 and V5 fixtures use a fixed `now_unix_millis` value you can replace to test time-based decisions.
- Shape fixtures support V2 (`wire = 2`, `v2::ShapeRequest` → `v2::ShapeResponse`) and V3 (`wire = 3`, `v3::ShapeRequest` → `v3::ShapeResponse` with `Passthrough` and `Shaped { body: Option<Box<[u8]>>, response_transform }`). Buffered-response and SSE fixtures use `wire = 2` with a synthetic principal and matching `Upstream` and `UpstreamIdentity` values.
- Frame fixtures use `v2::TransformRealtimeFrameRequest` (`wire = 2`).

The provider fixture set exercises the request, response, and streaming
boundaries without contacting a provider:

- **OpenAI** covers Responses and Chat Completions request/response/SSE
  payloads, including the Responses path and representative
  `response.created` event.
- **Gemini** covers native `generateContent` and
  `streamGenerateContent` payloads, response bodies, and streaming events.
  Fixtures use synthetic upstream identities and contain no credential
  material.

For Gemini OAuth Code Assist, a shape plugin may additionally export the
optional `shape_envelope_gemini` hook. The Gemini-selected session calls it
with a `ShapeEnvelopeGeminiRequest` fixture only when the export is present.
When it is absent, the harness skips that call and still requires the
provider's required shape boundary to pass.

Add provider-selected coverage for every qualified hook you implement, and omit
unsupported hooks instead of adding placeholder handlers. Conformance checks
boundary encoding, decoding, registration, and traps; provider semantics,
network behavior, credentials, and billing belong in separate tests.

## Wire Version Bump Policy

Bump a hook's wire version when the hook request or response layout changes
incompatibly. Examples include adding fields, removing fields, renaming fields,
reordering fields, changing field types, or changing enum variants.

When a future public plugin boundary needs a new incompatible layout, update the
affected hook's version, supported-version list, admission fingerprints, probe
fixtures, and conformance coverage together.
