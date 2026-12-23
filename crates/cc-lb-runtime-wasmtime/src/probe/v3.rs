use std::sync::Arc;

use cc_lb_plugin_wire::schema::{HookKind, ProviderFamily};
use cc_lb_plugin_wire::v3::{self, ArchivedShapeResponse, ShapeRequest};
use rkyv::rancor::Error as RkyvError;

use crate::cache::call_hook_export_scoped;
use crate::cell::PluginCell;
use crate::error::WasmtimeRuntimeError;

use super::{copy_aligned, map_probe_call_error, probe_failed, sample_body, sample_path};

pub(super) fn probe_shape_v3(
    cell: &Arc<PluginCell>,
    provider: ProviderFamily,
    export: &str,
) -> Result<(), WasmtimeRuntimeError> {
    let input =
        rkyv::to_bytes::<RkyvError>(&sample_shape_request_v3(provider)).map_err(|error| {
            probe_failed(HookKind::Shape, format!("encode V3 ShapeRequest: {error}"))
        })?;
    let output = call_hook_export_scoped(
        cell,
        input.as_slice(),
        HookKind::Shape,
        export,
        copy_aligned,
    )
    .map_err(|error| map_probe_call_error(HookKind::Shape, error))?;
    rkyv::access::<ArchivedShapeResponse, RkyvError>(&output).map_err(|error| {
        probe_failed(HookKind::Shape, format!("decode V3 ShapeResponse: {error}"))
    })?;
    Ok(())
}

fn sample_shape_request_v3(provider: ProviderFamily) -> ShapeRequest {
    let base_url = Some(Box::from("https://example.test"));
    ShapeRequest {
        request_id: Box::from("probe-req-1"),
        method: Box::from("POST"),
        path: Box::from(sample_path(provider)),
        query: None,
        headers: Box::new([v3::Header {
            name: Box::from("content-type"),
            value: Box::from(&b"application/json"[..]),
        }]),
        body: Box::from(sample_body(provider)),
        principal: v3::Principal {
            id: Box::from("probe-principal"),
            kind: Box::from("api_key"),
            claims: Box::new([]),
        },
        upstream: match provider {
            ProviderFamily::Anthropic => v3::Upstream::AnthropicDirect { base_url },
            ProviderFamily::Openai | ProviderFamily::Xai | ProviderFamily::Muse => {
                v3::Upstream::OpenaiDirect { base_url }
            }
            ProviderFamily::Gemini => v3::Upstream::GeminiDirect { base_url },
        },
        upstream_identity: v3::UpstreamIdentity {
            provider: Box::from(provider.as_str()),
            credential_kind: Box::from("api_key"),
            upstream_id: Box::from("probe-upstream"),
            name: Box::from("Probe upstream"),
            base_url: Some(Box::from("https://example.test")),
            gemini_oauth_profile: None,
            code_assist_project_id: None,
        },
    }
}
