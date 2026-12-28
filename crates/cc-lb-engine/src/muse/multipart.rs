//! Reads the routing fields of Muse multipart requests. The original bytes are
//! always what is forwarded.

use axum::body::Body;
use bytes::Bytes;
use http::HeaderMap;
use serde_json::{Map, Value};

use crate::provider_capability::ProviderCapability;

/// Text fields hold a model name, a flag, or the transcription settings.
const MAX_FIELD_BYTES: usize = 64 * 1024;

/// Returns the control fields as the JSON body the same operation would take,
/// or `None` when the form cannot be read. Meta classifies malformed forms.
pub(crate) async fn control_fields(
    _auth: &crate::authn_rail::Authenticated,
    capability: ProviderCapability,
    headers: &HeaderMap,
    body: &Bytes,
) -> Option<Value> {
    let content_type = headers.get(http::header::CONTENT_TYPE)?.to_str().ok()?;
    let boundary = multer::parse_boundary(content_type).ok()?;
    let stream = Body::from(body.clone()).into_data_stream();
    let mut multipart = multer::Multipart::new(stream, boundary);
    let mut fields = Map::new();
    while let Some(mut field) = multipart.next_field().await.ok()? {
        let Some(name) = field.name().map(str::to_owned) else {
            continue;
        };
        if capability == ProviderCapability::MuseTranscribe {
            if name == "request" {
                let raw = bounded(&mut field).await?;
                return sonic_rs::from_slice::<Value>(&raw)
                    .ok()
                    .filter(Value::is_object);
            }
            continue;
        }
        if field.file_name().is_some() {
            continue;
        }
        let value = match name.as_str() {
            "model" | "prompt_cache_key" => Value::String(text(&mut field).await?),
            "n" => text(&mut field)
                .await?
                .trim()
                .parse::<u64>()
                .map_or(Value::Null, Value::from),
            "stream" => Value::Bool(text(&mut field).await?.trim() == "true"),
            _ => continue,
        };
        fields.entry(name).or_insert(value);
    }
    Some(Value::Object(fields))
}

async fn text(field: &mut multer::Field<'_>) -> Option<String> {
    String::from_utf8(bounded(field).await?).ok()
}

async fn bounded(field: &mut multer::Field<'_>) -> Option<Vec<u8>> {
    let mut buffer = Vec::new();
    while let Some(chunk) = field.chunk().await.ok()? {
        if buffer.len() + chunk.len() > MAX_FIELD_BYTES {
            return None;
        }
        buffer.extend_from_slice(&chunk);
    }
    Some(buffer)
}
