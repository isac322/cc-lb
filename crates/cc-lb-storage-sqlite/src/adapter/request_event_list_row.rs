use std::collections::BTreeMap;

use cc_lb_storage_api::{
    MediaUsage, Provider, RequestEventKind, RequestEventListItem, RequestProtocol, StorageError,
    StorageResult,
};
use uuid::Uuid;

use super::request_event_list_sql::ListRow;
use super::request_event_row::parse_audio_activity;
use super::request_events::i64_to_u64;

pub(super) fn list_row_to_item(row: ListRow) -> StorageResult<RequestEventListItem> {
    Ok(RequestEventListItem {
        ts: i64_to_u64(row.ts, "request event list ts")?,
        ts_ms: row
            .ts_ms
            .map(|value| i64_to_u64(value, "request event list ts_ms"))
            .transpose()?,
        request_id: row.request_id,
        event_id: row.event_id,
        source_kind: row.source_kind,
        event_kind: row
            .event_kind
            .as_deref()
            .map(parse_event_kind)
            .transpose()?,
        ingress_provider: row
            .ingress_provider
            .as_deref()
            .map(parse_ingress_provider)
            .transpose()?,
        protocol: row.protocol.as_deref().map(parse_protocol).transpose()?,
        principal_id: row.principal_id,
        upstream_id: row
            .upstream_id
            .map(|value| parse_uuid(&value, "request event list upstream_id"))
            .transpose()?,
        upstream_name: row.upstream_name,
        thread_id: row.thread_id,
        observed_session_id: row.observed_session_id,
        request_kind: row.request_kind,
        harness_identity: row.harness_identity.into_identity(),
        claude_agent_id: row.claude_agent_id,
        claude_parent_agent_id: row.claude_parent_agent_id,
        parent_session_id: row.parent_session_id,
        client_app: row.client_app,
        session_id_source: row.session_id_source,
        model: row.model,
        reasoning_effort: row.reasoning_effort,
        thinking_level: row.thinking_level,
        thinking_budget_tokens: row
            .thinking_budget_tokens
            .map(|value| i64_to_u64(value, "request event list thinking_budget_tokens"))
            .transpose()?,
        thinking_tokens: row
            .thinking_tokens
            .map(|value| i64_to_u64(value, "request event list thinking_tokens"))
            .transpose()?,
        service_tier: row.service_tier,
        status: match row.status {
            Some(value) => u16::try_from(value).map_err(|_| StorageError::Corrupted {
                message: "request event list status out of range".to_owned(),
            })?,
            None => {
                return Err(StorageError::Corrupted {
                    message: "request event list status missing from relational row".to_owned(),
                });
            }
        },
        error_code: row.error_code,
        upstream_error_type: row.upstream_error_type,
        upstream_error_message: row.upstream_error_message,
        upstream_error_code: row.upstream_error_code,
        duration_ms: row
            .duration_ms
            .map(|value| i64_to_u64(value, "request event list duration_ms"))
            .transpose()?
            .unwrap_or(0),
        auth_ms: row
            .auth_ms
            .map(|value| i64_to_u64(value, "request event list auth_ms"))
            .transpose()?,
        route_ms: row
            .route_ms
            .map(|value| i64_to_u64(value, "request event list route_ms"))
            .transpose()?,
        limit_reserve_ms: row
            .limit_reserve_ms
            .map(|value| i64_to_u64(value, "request event list limit_reserve_ms"))
            .transpose()?,
        request_body_read_ms: row
            .request_body_read_ms
            .map(|value| i64_to_u64(value, "request event list request_body_read_ms"))
            .transpose()?,
        request_body_bytes: row
            .request_body_bytes
            .map(|value| i64_to_u64(value, "request event list request_body_bytes"))
            .transpose()?,
        request_body_first_chunk_ms: row.request_body_first_chunk_ms,
        request_body_receive_ms: row.request_body_receive_ms,
        request_body_wait_ms: row.request_body_wait_ms,
        request_body_process_ms: row.request_body_process_ms,
        request_body_chunk_count: row
            .request_body_chunk_count
            .map(|value| i64_to_u64(value, "request event list request_body_chunk_count"))
            .transpose()?,
        response_body_wait_ms: row.response_body_wait_ms,
        response_body_process_ms: row.response_body_process_ms,
        response_body_downstream_poll_gap_ms: row.response_body_downstream_poll_gap_ms,
        retry_overhead_ms: row.retry_overhead_ms,
        json_parse_ms: row.json_parse_ms,
        cache_structure_ms: row.cache_structure_ms,
        cache_token_key_ms: row.cache_token_key_ms,
        cache_count_lookup_ms: row.cache_count_lookup_ms,
        cache_tokenizer_queue_ms: row.cache_tokenizer_queue_ms,
        cache_serialize_ms: row.cache_serialize_ms,
        cache_tokenize_ms: row.cache_tokenize_ms,
        prepare_signer_ms: row.prepare_signer_ms,
        bulkhead_wait_ms: row
            .bulkhead_wait_ms
            .map(|value| i64_to_u64(value, "request event list bulkhead_wait_ms"))
            .transpose()?,
        dns_ms: row
            .dns_ms
            .map(|value| i64_to_u64(value, "request event list dns_ms"))
            .transpose()?,
        connect_ms: row
            .connect_ms
            .map(|value| i64_to_u64(value, "request event list connect_ms"))
            .transpose()?,
        connection_reused: row.connection_reused.map(|value| value != 0),
        finalize_ms: row
            .finalize_ms
            .map(|value| i64_to_u64(value, "request event list finalize_ms"))
            .transpose()?,
        proxy_setup_ms: row
            .proxy_setup_ms
            .map(|value| i64_to_u64(value, "request event list proxy_setup_ms"))
            .transpose()?,
        shape_ms: row
            .shape_ms
            .map(|value| i64_to_u64(value, "request event list shape_ms"))
            .transpose()?,
        sign_ms: row
            .sign_ms
            .map(|value| i64_to_u64(value, "request event list sign_ms"))
            .transpose()?,
        upstream_ttfb_ms: row
            .upstream_ttfb_ms
            .map(|value| i64_to_u64(value, "request event list upstream_ttfb_ms"))
            .transpose()?,
        upstream_body_ms: row
            .upstream_body_ms
            .map(|value| i64_to_u64(value, "request event list upstream_body_ms"))
            .transpose()?,
        stream_first_content_delta_ms: row
            .stream_first_content_delta_ms
            .map(|value| i64_to_u64(value, "request event list stream_first_content_delta_ms"))
            .transpose()?,
        stream_last_content_delta_ms: row
            .stream_last_content_delta_ms
            .map(|value| i64_to_u64(value, "request event list stream_last_content_delta_ms"))
            .transpose()?,
        inter_token_avg_ms: row
            .inter_token_avg_ms
            .map(|value| i64_to_u64(value, "request event list inter_token_avg_ms"))
            .transpose()?,
        input_tokens: row
            .input_tokens
            .map(|value| i64_to_u64(value, "request event list input_tokens"))
            .transpose()?,
        output_tokens: row
            .output_tokens
            .map(|value| i64_to_u64(value, "request event list output_tokens"))
            .transpose()?,
        cache_creation_input_tokens: row
            .cache_creation_input_tokens
            .map(|value| i64_to_u64(value, "request event list cache_creation_input_tokens"))
            .transpose()?,
        cache_creation_input_tokens_5m: row
            .cache_creation_input_tokens_5m
            .map(|value| i64_to_u64(value, "request event list cache_creation_input_tokens_5m"))
            .transpose()?,
        cache_creation_input_tokens_1h: row
            .cache_creation_input_tokens_1h
            .map(|value| i64_to_u64(value, "request event list cache_creation_input_tokens_1h"))
            .transpose()?,
        cache_read_input_tokens: row
            .cache_read_input_tokens
            .map(|value| i64_to_u64(value, "request event list cache_read_input_tokens"))
            .transpose()?,
        audio_activity: row
            .audio_activity
            .as_deref()
            .map(parse_audio_activity)
            .transpose()?,
        input_audio_tokens: row
            .input_audio_tokens
            .map(|value| i64_to_u64(value, "request event list input_audio_tokens"))
            .transpose()?,
        cache_read_audio_tokens: row
            .cache_read_audio_tokens
            .map(|value| i64_to_u64(value, "request event list cache_read_audio_tokens"))
            .transpose()?,
        tool_use_prompt_audio_tokens: row
            .tool_use_prompt_audio_tokens
            .map(|value| i64_to_u64(value, "request event list tool_use_prompt_audio_tokens"))
            .transpose()?,
        output_audio_tokens: row
            .output_audio_tokens
            .map(|value| i64_to_u64(value, "request event list output_audio_tokens"))
            .transpose()?,
        first_meaningful_output_ms: row
            .first_meaningful_output_ms
            .map(|value| i64_to_u64(value, "request event list first_meaningful_output_ms"))
            .transpose()?,
        tool_use_prompt_tokens: row
            .tool_use_prompt_tokens
            .map(|value| i64_to_u64(value, "request event list tool_use_prompt_tokens"))
            .transpose()?,
        cache_write_input_tokens: row
            .cache_write_input_tokens
            .map(|value| i64_to_u64(value, "request event list cache_write_input_tokens"))
            .transpose()?,
        cache_write_input_tokens_30m: row
            .cache_write_input_tokens_30m
            .map(|value| i64_to_u64(value, "request event list cache_write_input_tokens_30m"))
            .transpose()?,
        cache_write_input_tokens_12h: row
            .cache_write_input_tokens_12h
            .map(|value| i64_to_u64(value, "request event list cache_write_input_tokens_12h"))
            .transpose()?,
        cost_usd_micros: row.cost_usd_micros,
        cost_input_micros: row.cost_input_micros,
        cost_output_micros: row.cost_output_micros,
        cost_cache_creation_5m_micros: row.cost_cache_creation_5m_micros,
        cost_cache_creation_1h_micros: row.cost_cache_creation_1h_micros,
        cost_cache_read_micros: row.cost_cache_read_micros,
        cost_cache_write_micros: row.cost_cache_write_micros,
        cost_cache_write_30m_micros: row.cost_cache_write_30m_micros,
        cost_cache_write_12h_micros: row.cost_cache_write_12h_micros,
        cost_source: row.cost_source,
        server_side_tool_usage: row
            .server_side_tool_usage_json
            .map(|json| {
                serde_json::from_str::<BTreeMap<String, u64>>(&json).map_err(|error| {
                    StorageError::Corrupted {
                        message: format!(
                            "request event list invalid server_side_tool_usage_json: {error}"
                        ),
                    }
                })
            })
            .transpose()?,
        media_usage: row
            .media_usage_json
            .map(|json| {
                serde_json::from_str::<MediaUsage>(&json).map_err(|error| StorageError::Corrupted {
                    message: format!("request event list invalid media_usage_json: {error}"),
                })
            })
            .transpose()?,
    })
}

pub(super) fn parse_ingress_provider(value: &str) -> StorageResult<Provider> {
    super::upstream_api_key::parse_provider(value).ok_or_else(|| StorageError::Corrupted {
        message: format!("request event unknown ingress_provider value: {value}"),
    })
}

fn parse_event_kind(value: &str) -> StorageResult<RequestEventKind> {
    value.parse().map_err(|_| StorageError::Corrupted {
        message: format!("request event list unknown event_kind value: {value}"),
    })
}

fn parse_protocol(value: &str) -> StorageResult<RequestProtocol> {
    value.parse().map_err(|_| StorageError::Corrupted {
        message: format!("request event list unknown protocol value: {value}"),
    })
}

fn parse_uuid(value: &str, field: &str) -> StorageResult<Uuid> {
    Uuid::parse_str(value).map_err(|_| StorageError::Corrupted {
        message: format!("{field} is not a valid uuid"),
    })
}
