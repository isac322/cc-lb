//! Provider-owned IDs named by Muse request and response bodies.
//!
//! Only schema positions are read. Tool arguments, tool schemas, and metadata
//! belong to the client and may use the same field names for its own values.

use cc_lb_storage_api::UpstreamAffinityKind as Kind;
use serde_json::Value;

use crate::provider_capability::ProviderCapability;

/// Whether Meta must still hold the referenced object.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Reference {
    /// The operation reads the object, so the caller must own it.
    Required,
    /// Replayed output that names an object the operation does not read. A
    /// known owner is preferred; an expired one must not block the replay.
    History,
}

/// Visits the IDs of `reference` strength in a request body.
pub(crate) fn visit_request<E>(
    capability: ProviderCapability,
    body: &Value,
    reference: Reference,
    visit: &mut impl FnMut(Kind, &str) -> Result<(), E>,
) -> Result<(), E> {
    match (capability, reference) {
        (
            ProviderCapability::MuseResponses | ProviderCapability::MuseResponsesInputTokens,
            Reference::Required,
        ) => {
            id(
                body.get("previous_response_id"),
                Kind::OpenaiResponseId,
                visit,
            )?;
            id(body.get("conversation"), Kind::OpenaiConversationId, visit)?;
            for item in items(body.get("input")) {
                if is_item_reference(item) {
                    id(item.get("id"), Kind::OpenaiResponseId, visit)?;
                }
                parts_file_ids(item.get("content"), visit)?;
                // A screenshot is one part; a function result may be many.
                match item.get("output") {
                    Some(output @ Value::Object(_)) => {
                        id(output.get("file_id"), Kind::MuseFileId, visit)?;
                    }
                    output => parts_file_ids(output, visit)?,
                }
            }
            for tool in items(body.get("tools")) {
                match tool.get("type").and_then(Value::as_str) {
                    Some("code_interpreter") => {
                        let container = tool.get("container");
                        id(container, Kind::MuseContainerId, visit)?;
                        for file in items(container.and_then(|value| value.get("file_ids"))) {
                            id(Some(file), Kind::MuseFileId, visit)?;
                        }
                    }
                    Some("image_generation") => id(
                        tool.pointer("/input_image_mask/file_id"),
                        Kind::MuseFileId,
                        visit,
                    )?,
                    _ => {}
                }
            }
            Ok(())
        }
        (
            ProviderCapability::MuseResponses | ProviderCapability::MuseResponsesInputTokens,
            Reference::History,
        ) => {
            for item in items(body.get("input")) {
                response_item_containers(item, visit)?;
            }
            Ok(())
        }
        (ProviderCapability::MuseChatCompletions, Reference::Required) => {
            for part in
                items(body.get("messages")).flat_map(|message| items(message.get("content")))
            {
                id(part.get("file_id"), Kind::MuseFileId, visit)?;
                for media in ["file", "input_audio", "image_url", "video_url"] {
                    id(
                        part.get(media).and_then(|value| value.get("file_id")),
                        Kind::MuseFileId,
                        visit,
                    )?;
                }
            }
            Ok(())
        }
        (
            ProviderCapability::MuseMessages | ProviderCapability::MuseCountTokens,
            Reference::Required,
        ) => {
            id(body.get("container"), Kind::MuseContainerId, visit)?;
            message_blocks(body.get("system"), visit)?;
            for message in items(body.get("messages")) {
                message_blocks(message.get("content"), visit)?;
            }
            Ok(())
        }
        (ProviderCapability::MuseImages, Reference::Required) => {
            for image in items(body.get("images")) {
                id(image.get("file_id"), Kind::MuseFileId, visit)?;
            }
            id(body.pointer("/mask/file_id"), Kind::MuseFileId, visit)
        }
        (ProviderCapability::MuseVideos, Reference::Required) => {
            for name in ["reference_images", "reference_videos", "reference_audios"] {
                for media in items(body.get(name)) {
                    media_ids(media, visit)?;
                }
            }
            body.get("previous_video")
                .map_or(Ok(()), |media| media_ids(media, visit))
        }
        (ProviderCapability::Muse3dGeneration, Reference::Required) => {
            // The 3D request schema is not published. Accept the media shapes
            // Muse uses elsewhere at the top level.
            media_ids(body, visit)?;
            for (_, field) in body.as_object().into_iter().flatten() {
                match field {
                    Value::Object(_) => media_ids(field, visit)?,
                    Value::Array(entries) => {
                        for entry in entries {
                            media_ids(entry, visit)?;
                        }
                    }
                    Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Visits the containers created or reused by one Responses output item.
pub(crate) fn response_item_containers<E>(
    item: &Value,
    visit: &mut impl FnMut(Kind, &str) -> Result<(), E>,
) -> Result<(), E> {
    id(item.get("container_id"), Kind::MuseContainerId, visit)?;
    for annotation in items(item.get("content")).flat_map(|part| items(part.get("annotations"))) {
        // `file_id` beside a container ID lives inside that container.
        id(annotation.get("container_id"), Kind::MuseContainerId, visit)?;
    }
    Ok(())
}

/// Visits the container named by one Messages server tool call.
pub(crate) fn message_block_container<E>(
    block: &Value,
    visit: &mut impl FnMut(Kind, &str) -> Result<(), E>,
) -> Result<(), E> {
    if block.get("type").and_then(Value::as_str) != Some("server_tool_use") {
        return Ok(());
    }
    id(
        block.pointer("/input/container_id"),
        Kind::MuseContainerId,
        visit,
    )
}

/// `type` is optional on both a message and an item reference. Only a complete
/// message is safe to treat as one: Meta may resolve anything else by its ID.
pub(crate) fn is_item_reference(item: &Value) -> bool {
    match item.get("type") {
        None | Some(Value::Null) => {
            !item.get("role").is_some_and(Value::is_string)
                || item.get("content").is_none_or(Value::is_null)
        }
        Some(item_type) => item_type.as_str() == Some("item_reference"),
    }
}

fn items(value: Option<&Value>) -> impl Iterator<Item = &Value> {
    value.and_then(Value::as_array).into_iter().flatten()
}

fn id<E>(
    value: Option<&Value>,
    kind: Kind,
    visit: &mut impl FnMut(Kind, &str) -> Result<(), E>,
) -> Result<(), E> {
    match value.and_then(|value| {
        value
            .as_str()
            .or_else(|| value.get("id").and_then(Value::as_str))
    }) {
        Some(id) if !id.is_empty() => visit(kind, id),
        _ => Ok(()),
    }
}

fn parts_file_ids<E>(
    content: Option<&Value>,
    visit: &mut impl FnMut(Kind, &str) -> Result<(), E>,
) -> Result<(), E> {
    for part in items(content) {
        id(part.get("file_id"), Kind::MuseFileId, visit)?;
    }
    Ok(())
}

fn media_ids<E>(
    media: &Value,
    visit: &mut impl FnMut(Kind, &str) -> Result<(), E>,
) -> Result<(), E> {
    id(media.get("file_id"), Kind::MuseFileId, visit)?;
    for file in items(media.get("file_ids")) {
        id(Some(file), Kind::MuseFileId, visit)?;
    }
    id(media.get("video_id"), Kind::MuseVideoId, visit)
}

fn message_blocks<E>(
    content: Option<&Value>,
    visit: &mut impl FnMut(Kind, &str) -> Result<(), E>,
) -> Result<(), E> {
    for block in items(content) {
        id(block.pointer("/source/file_id"), Kind::MuseFileId, visit)?;
        match block.get("type").and_then(Value::as_str) {
            Some("container_upload") => id(block.get("file_id"), Kind::MuseFileId, visit)?,
            Some("tool_result") => message_blocks(block.get("content"), visit)?,
            // `code_execution_output` names files inside the container.
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::convert::Infallible;

    fn collect(
        capability: ProviderCapability,
        body: Value,
        reference: Reference,
    ) -> Vec<(Kind, String)> {
        let mut found = Vec::new();
        visit_request(capability, &body, reference, &mut |kind, id| {
            found.push((kind, id.to_owned()));
            Ok::<_, Infallible>(())
        })
        .unwrap_or_else(|never| match never {});
        found
    }

    #[test]
    fn responses_references_ignore_client_owned_fields() {
        let body = json!({
            "previous_response_id": "resp_1",
            "metadata": {"file_id": "client-meta"},
            "input": [
                {"role": "user", "content": [
                    {"type": "input_file", "file_id": "file-1"},
                    {"type": "input_video", "file_id": "file-2"}
                ]},
                {"type": "computer_call_output", "output": {"file_id": "file-3"}},
                {"type": "function_call", "arguments": "{\"file_id\":\"client-arg\"}"},
                {"type": "code_interpreter_call", "container_id": "cntr_old"}
            ],
            "tools": [
                {"type": "code_interpreter", "container": {"type": "auto", "file_ids": ["file-4"]}},
                {"type": "function", "parameters": {"file_id": "client-schema"}}
            ]
        });
        for capability in [
            ProviderCapability::MuseResponses,
            ProviderCapability::MuseResponsesInputTokens,
        ] {
            assert_eq!(
                collect(capability, body.clone(), Reference::Required),
                [
                    (Kind::OpenaiResponseId, "resp_1".to_owned()),
                    (Kind::MuseFileId, "file-1".to_owned()),
                    (Kind::MuseFileId, "file-2".to_owned()),
                    (Kind::MuseFileId, "file-3".to_owned()),
                    (Kind::MuseFileId, "file-4".to_owned()),
                ]
            );
            assert_eq!(
                collect(capability, body.clone(), Reference::History),
                [(Kind::MuseContainerId, "cntr_old".to_owned())]
            );
        }
    }

    #[test]
    fn item_references_are_told_apart_from_replayed_items() {
        let body = json!({"input": [
            {"type": "item_reference", "id": "msg_1"},
            {"id": "msg_2"},
            {"type": null, "id": "msg_3", "role": null, "content": null},
            {"id": "msg_replayed", "role": "assistant", "content": "hi"},
            {"type": "message", "id": "msg_typed", "role": "assistant", "content": []},
            {"type": "function_call", "id": "fc_1", "call_id": "call_1", "arguments": "{}"}
        ]});
        for capability in [
            ProviderCapability::MuseResponses,
            ProviderCapability::MuseResponsesInputTokens,
        ] {
            assert_eq!(
                collect(capability, body.clone(), Reference::Required),
                ["msg_1", "msg_2", "msg_3"].map(|id| (Kind::OpenaiResponseId, id.to_owned()))
            );
        }
    }

    #[test]
    fn messages_references_skip_tool_input_and_container_files() {
        let body = json!({
            "container": "cntr_1",
            "messages": [
                {"role": "user", "content": [
                    {"type": "image", "source": {"type": "file", "file_id": "file-1"}},
                    {"type": "container_upload", "file_id": "file-2"},
                    {"type": "tool_result", "content": [
                        {"type": "document", "source": {"type": "file", "file_id": "file-3"}}
                    ]}
                ]},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "input": {"file_id": "client", "source": {"file_id": "client"}}},
                    {"type": "code_execution_tool_result", "content": {
                        "content": [{"type": "code_execution_output", "file_id": "cfile_1"}]
                    }}
                ]}
            ]
        });
        assert_eq!(
            collect(
                ProviderCapability::MuseCountTokens,
                body,
                Reference::Required
            ),
            [
                (Kind::MuseContainerId, "cntr_1".to_owned()),
                (Kind::MuseFileId, "file-1".to_owned()),
                (Kind::MuseFileId, "file-2".to_owned()),
                (Kind::MuseFileId, "file-3".to_owned()),
            ]
        );
    }

    #[test]
    fn media_and_chat_references_cover_every_input_slot() {
        assert_eq!(
            collect(
                ProviderCapability::MuseVideos,
                json!({
                    "reference_images": [{"file_id": "file-i"}],
                    "reference_videos": [{"video_id": "video-r"}, {"file_id": "file-v"}],
                    "reference_audios": [{"file_id": "file-a"}],
                    "previous_video": {"video_id": "video-p"}
                }),
                Reference::Required
            ),
            [
                (Kind::MuseFileId, "file-i".to_owned()),
                (Kind::MuseVideoId, "video-r".to_owned()),
                (Kind::MuseFileId, "file-v".to_owned()),
                (Kind::MuseFileId, "file-a".to_owned()),
                (Kind::MuseVideoId, "video-p".to_owned()),
            ]
        );
        assert_eq!(
            collect(
                ProviderCapability::MuseChatCompletions,
                json!({"messages": [{"content": [{"type": "file", "file": {"file_id": "file-c"}}]}]}),
                Reference::Required
            ),
            [(Kind::MuseFileId, "file-c".to_owned())]
        );
        assert_eq!(
            collect(
                ProviderCapability::MuseImages,
                json!({"images": [{"file_id": "file-e"}, {"image_url": "https://example.com/a.png"}]}),
                Reference::Required
            ),
            [(Kind::MuseFileId, "file-e".to_owned())]
        );
    }
}
