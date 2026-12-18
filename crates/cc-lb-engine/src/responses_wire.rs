//! Shared borrowed readers for OpenAI-shaped Responses and Chat Completions JSON bodies.

use serde_json::Value;

const MAX_REASONING_EFFORT_BYTES: usize = 64;

/// Reads a bounded non-empty `reasoning.effort` string from a Responses request body.
pub(crate) fn reasoning_effort_from_responses_body(value: &Value) -> Option<String> {
    value
        .get("reasoning")
        .and_then(|reasoning| reasoning.get("effort"))
        .and_then(Value::as_str)
        .filter(|effort| !effort.is_empty() && effort.len() <= MAX_REASONING_EFFORT_BYTES)
        .map(str::to_owned)
}

/// Reads a bounded non-empty `reasoning_effort` string from a Chat Completions request body.
pub(crate) fn reasoning_effort_from_chat_body(value: &Value) -> Option<String> {
    value
        .get("reasoning_effort")
        .and_then(Value::as_str)
        .filter(|effort| !effort.is_empty() && effort.len() <= MAX_REASONING_EFFORT_BYTES)
        .map(str::to_owned)
}

/// Reads a non-empty `prompt_cache_key` from a Responses request body.
pub(crate) fn prompt_cache_key(value: &Value) -> Option<&str> {
    value
        .get("prompt_cache_key")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty())
}

/// Reads a non-empty `conversation` identifier from a Responses request body,
/// accepting either `"conversation": "conv_..."` or `"conversation": {"id": "conv_..."}`.
pub(crate) fn conversation_id(value: &Value) -> Option<&str> {
    match value.get("conversation") {
        Some(Value::String(id)) if !id.is_empty() => Some(id.as_str()),
        Some(Value::Object(obj)) => obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_responses_and_chat_wire_fields() {
        let resp = json!({
            "reasoning": { "effort": "high" },
            "prompt_cache_key": "cache-k-1",
            "conversation": { "id": "conv_123" }
        });
        assert_eq!(
            reasoning_effort_from_responses_body(&resp).as_deref(),
            Some("high")
        );
        assert_eq!(prompt_cache_key(&resp), Some("cache-k-1"));
        assert_eq!(conversation_id(&resp), Some("conv_123"));

        let str_conv = json!({ "conversation": "conv_456" });
        assert_eq!(conversation_id(&str_conv), Some("conv_456"));

        let chat = json!({ "reasoning_effort": "medium" });
        assert_eq!(
            reasoning_effort_from_chat_body(&chat).as_deref(),
            Some("medium")
        );
    }
}
