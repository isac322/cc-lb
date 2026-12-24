#![forbid(unsafe_code)]

use std::fmt;

use bytes::Bytes;
use cc_lb_domain::{VertexTarget, VertexUpstreamConfig, vertex::origin};
use url::Url;

/// Error constructing a Vertex route or rewriting a request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VertexRouteError {
    /// The ingress route or model resource is not valid.
    InvalidRoute,
    /// The request body contains an ambiguous or invalid resource reference.
    InvalidBody,
}

impl fmt::Display for VertexRouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidRoute => "invalid Vertex route",
            Self::InvalidBody => "invalid Vertex request body",
        })
    }
}

impl std::error::Error for VertexRouteError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VertexRoute {
    Generate,
    Stream,
    Live,
    Count,
    CachedCreate,
    Models,
    ModelGet,
}

pub fn model_id(value: &str) -> Result<&str, VertexRouteError> {
    let value = value.strip_prefix("models/").unwrap_or(value);
    if value.is_empty()
        || value.len() > 256
        || value.contains('%')
        || !value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(VertexRouteError::InvalidRoute);
    }
    Ok(value)
}

/// A model name as a Live setup may spell it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveModelRef<'a> {
    /// The bare model ID, which policy, limits, prices and records use.
    pub model: &'a str,
    /// The project and location of a full resource name.
    pub target: Option<(&'a str, &'a str)>,
    /// Whether the name is a Vertex publisher resource, which only the Vertex
    /// address accepts.
    pub publisher: bool,
}

/// Reads `projects/{p}/locations/{l}/publishers/google/models/{m}`,
/// `publishers/google/models/{m}`, `models/{m}` or `{m}`.
pub fn live_model_ref(value: &str) -> Result<LiveModelRef<'_>, VertexRouteError> {
    const PUBLISHER: &str = "publishers/google/models/";

    let (target, name) = match value.strip_prefix("projects/") {
        Some(rest) => {
            let mut parts = rest.splitn(4, '/');
            let (Some(project), Some("locations"), Some(location), Some(name)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return Err(VertexRouteError::InvalidRoute);
            };
            if project.is_empty() || location.is_empty() {
                return Err(VertexRouteError::InvalidRoute);
            }
            (Some((project, location)), name)
        }
        None => (None, value),
    };
    let (publisher, name) = match name.strip_prefix(PUBLISHER) {
        // `model_id` would accept a second collection prefix.
        Some(model) if !model.contains('/') => (true, model),
        None if target.is_none() => (false, name),
        _ => return Err(VertexRouteError::InvalidRoute),
    };
    Ok(LiveModelRef {
        model: model_id(name)?,
        target,
        publisher,
    })
}

pub fn ingress_path(path: &str) -> Result<(VertexRoute, Option<&str>), VertexRouteError> {
    let path = path.strip_prefix("/gemini").unwrap_or(path);
    if path.starts_with("/ws/") {
        return Ok((VertexRoute::Live, None));
    }
    let rest = if let Some(rest) = path.strip_prefix("/v1beta/") {
        rest
    } else if let Some(rest) = path.strip_prefix("/v1/") {
        rest
    } else {
        return Err(VertexRouteError::InvalidRoute);
    };
    if rest == "cachedContents" {
        return Ok((VertexRoute::CachedCreate, None));
    }
    if rest == "models" {
        return Ok((VertexRoute::Models, None));
    }
    let rest = rest
        .strip_prefix("models/")
        .ok_or(VertexRouteError::InvalidRoute)?;
    if let Some((model, operation)) = rest.rsplit_once(':') {
        let operation = match operation {
            "generateContent" => VertexRoute::Generate,
            "streamGenerateContent" => VertexRoute::Stream,
            "countTokens" => VertexRoute::Count,
            _ => return Err(VertexRouteError::InvalidRoute),
        };
        return Ok((operation, Some(model_id(model)?)));
    }
    Ok((VertexRoute::ModelGet, Some(model_id(rest)?)))
}

/// Longest reason a WebSocket close frame can carry (RFC 6455, section 5.5).
const MAX_CLOSE_REASON_BYTES: usize = 123;

/// Reports whether a Vertex error message says that `model` itself is not
/// served at the requested location.
///
/// Live close reasons may be cut at the frame limit, so a message that ends
/// there inside the model name still counts. Every other message must name the
/// exact model.
pub fn rejects_publisher_model(message: &str, model: &str) -> bool {
    const LEAD: &str = "publisher model";
    const RESOURCE: &str = "publishers/google/models/";
    if !message
        .get(..LEAD.len())
        .is_some_and(|lead| lead.eq_ignore_ascii_case(LEAD))
    {
        return false;
    }
    let Some((_, named)) = message.split_once(RESOURCE) else {
        return false;
    };
    let end = named
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
        .unwrap_or(named.len());
    let run = &named[..end];
    if run == model || run.trim_end_matches('.') == model {
        return true;
    }
    // A multi-byte character at the limit can leave up to three bytes unused.
    let truncated = end == named.len()
        && (MAX_CLOSE_REASON_BYTES - 3..=MAX_CLOSE_REASON_BYTES).contains(&message.len());
    truncated && !run.is_empty() && model.starts_with(run)
}

pub fn route_query(url: &Url, route: VertexRoute) -> String {
    let mut pairs = Vec::new();
    for (key, value) in url.query_pairs() {
        let keep = match route {
            VertexRoute::Generate | VertexRoute::Count | VertexRoute::Stream => key == "alt",
            VertexRoute::Live | VertexRoute::CachedCreate => false,
            VertexRoute::Models | VertexRoute::ModelGet => key == "pageSize" || key == "pageToken",
        };
        if keep {
            pairs.push((key.into_owned(), value.into_owned()));
        }
    }
    if matches!(route, VertexRoute::Stream) && !pairs.iter().any(|(key, _)| key == "alt") {
        pairs.push(("alt".to_owned(), "sse".to_owned()));
    }
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        serializer.append_pair(&key, &value);
    }
    serializer.finish()
}

pub fn vertex_path(cfg: &VertexUpstreamConfig, route: VertexRoute, model: Option<&str>) -> String {
    let version = cfg.api_version.as_str();
    let prefix = match &cfg.target {
        VertexTarget::Express => format!("/{version}/publishers/google"),
        VertexTarget::Regional {
            project_id,
            location,
        } => {
            format!("/{version}/projects/{project_id}/locations/{location}/publishers/google")
        }
    };
    match route {
        VertexRoute::Generate => format!(
            "{prefix}/models/{}:generateContent",
            model.unwrap_or_default()
        ),
        VertexRoute::Stream => format!(
            "{prefix}/models/{}:streamGenerateContent",
            model.unwrap_or_default()
        ),
        VertexRoute::Count => {
            format!("{prefix}/models/{}:countTokens", model.unwrap_or_default())
        }
        VertexRoute::CachedCreate => match &cfg.target {
            VertexTarget::Regional {
                project_id,
                location,
            } => {
                format!("/{version}/projects/{project_id}/locations/{location}/cachedContents")
            }
            VertexTarget::Express => format!("/{version}/cachedContents"),
        },
        // The publisher model catalog (`publishers.models.list/get`) is a
        // projectless resource: Vertex returns 404 for the
        // `projects/{p}/locations/{l}/publishers/...` form, even on regional hosts.
        VertexRoute::Models => format!("/{version}/publishers/google/models"),
        VertexRoute::ModelGet => format!(
            "/{version}/publishers/google/models/{}",
            model.unwrap_or_default()
        ),
        VertexRoute::Live => format!("{prefix}/models"),
    }
}

fn endpoint_url(
    cfg: &VertexUpstreamConfig,
    base_url: Option<&Url>,
) -> Result<Url, VertexRouteError> {
    base_url
        .cloned()
        .or_else(|| Url::parse(&origin(&cfg.target)).ok())
        .ok_or(VertexRouteError::InvalidRoute)
}

pub fn build_url(
    cfg: &VertexUpstreamConfig,
    base_url: Option<&Url>,
    route: VertexRoute,
    model: Option<&str>,
    query: &str,
) -> Result<Url, VertexRouteError> {
    let base = endpoint_url(cfg, base_url)?;
    Ok(cc_lb_upstream::upstream_request_url(
        &base,
        &vertex_path(cfg, route, model),
        (!query.is_empty()).then_some(query),
    ))
}

/// Builds the Vertex Live WebSocket endpoint for a persisted target.
pub fn vertex_live_target(
    cfg: &VertexUpstreamConfig,
    base_url: Option<&Url>,
) -> Result<Url, VertexRouteError> {
    let mut target = endpoint_url(cfg, base_url)?;
    target
        .set_scheme("wss")
        .map_err(|_| VertexRouteError::InvalidRoute)?;
    target.set_path(&format!(
        "/ws/google.cloud.aiplatform.{}.LlmBidiService/BidiGenerateContent",
        cfg.api_version.as_str()
    ));
    target.set_query(None);
    Ok(target)
}

/// Rewrites the model in a Gemini Live setup frame without changing other fields.
pub fn rewrite_live_setup_model(
    frame: &[u8],
    cfg: &VertexUpstreamConfig,
) -> Result<Option<Bytes>, VertexRouteError> {
    let scanned = scan_json(frame).map_err(|_| VertexRouteError::InvalidBody)?;
    validate_json_object(frame).map_err(|_| VertexRouteError::InvalidBody)?;
    let Some(setup) = scanned
        .object_field(JsonKey::Setup)
        .and_then(|field| field.node.object.as_ref())
    else {
        return Ok(None);
    };
    let Some(model_field) = setup.iter().find(|field| field.key == JsonKey::Model) else {
        return Ok(None);
    };
    let value = string_value(frame, &model_field.node).ok_or(VertexRouteError::InvalidBody)?;
    let model = live_model_ref(&value)?.model;
    let replacement = serde_json::to_vec(&live_model_name(cfg, model))
        .map_err(|_| VertexRouteError::InvalidBody)?;
    let mut out = frame.to_vec();
    out.splice(model_field.node.start..model_field.node.end, replacement);
    Ok(Some(Bytes::from(out)))
}

/// Result of rewriting a Vertex AI request body (possibly unchanged zero-copy `Bytes`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VertexBodyRewrite {
    /// Outbound body bytes (shared with inbound `Bytes` when no mutation is needed).
    pub body: Bytes,
    /// Optional Vertex PayGo header derived from `serviceTier` / `service_tier` (`priority` or `flex`).
    pub shared_request_type: Option<&'static str>,
}

pub fn rewrite_request_body_for_route(
    body: &Bytes,
    cfg: &VertexUpstreamConfig,
    route: VertexRoute,
) -> Result<Option<VertexBodyRewrite>, VertexRouteError> {
    match route {
        VertexRoute::CachedCreate => rewrite_cached_create(body, cfg).map(|body| {
            Some(VertexBodyRewrite {
                body,
                shared_request_type: None,
            })
        }),
        VertexRoute::Generate | VertexRoute::Stream | VertexRoute::Count => {
            rewrite_request_body_inner(body, cfg, route)
                .map(Some)
                .map_err(|_| VertexRouteError::InvalidBody)
        }
        VertexRoute::Models | VertexRoute::ModelGet | VertexRoute::Live => Ok(None),
    }
}

/// Rewrites `serviceTier`, missing content `role`, `model`, and `cachedContent` for generate/stream/count routes.
pub fn rewrite_request_body(
    body: &Bytes,
    cfg: &VertexUpstreamConfig,
    route: VertexRoute,
) -> Result<VertexBodyRewrite, VertexRouteError> {
    rewrite_request_body_inner(body, cfg, route).map_err(|_| VertexRouteError::InvalidBody)
}

fn live_model_name(cfg: &VertexUpstreamConfig, model: &str) -> String {
    match &cfg.target {
        VertexTarget::Express => format!("models/{model}"),
        VertexTarget::Regional {
            project_id,
            location,
        } => {
            format!("projects/{project_id}/locations/{location}/publishers/google/models/{model}")
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum JsonKey {
    Model,
    CachedContent,
    GenerateContentRequest,
    Setup,
    SnakeCachedContent,
    SnakeGenerateContentRequest,
    ServiceTier,
    SnakeServiceTier,
    Contents,
    Role,
    Other,
}

#[derive(Clone, Debug)]
struct JsonNode {
    start: usize,
    end: usize,
    object: Option<Vec<JsonField>>,
    array: Option<Vec<JsonNode>>,
}
#[derive(Clone, Debug)]
struct JsonField {
    key: JsonKey,
    key_start: usize,
    node: JsonNode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VertexServiceTierAction {
    /// Strip from body and set `x-vertex-ai-llm-shared-request-type`.
    Header(&'static str),
    /// Strip from body; Vertex defaults to Standard PayGo (`ON_DEMAND`).
    StripOnly,
    /// Unrecognized or malformed value; leave untouched so Vertex rejects it.
    Unsupported,
}

impl JsonNode {
    fn object_field(&self, key: JsonKey) -> Option<&JsonField> {
        self.object.as_ref()?.iter().find(|field| field.key == key)
    }
}

fn string_value(input: &[u8], node: &JsonNode) -> Option<String> {
    (node.start < node.end && input.get(node.start) == Some(&b'"'))
        .then(|| serde_json::from_slice(&input[node.start..node.end]).ok())
        .flatten()
}

fn scan_json(input: &[u8]) -> Result<JsonNode, ()> {
    let (node, pos) = scan_value(input, 0, 0, true)?;
    if skip_ws(input, pos) != input.len() {
        return Err(());
    }
    Ok(node)
}

fn skip_ws(input: &[u8], mut pos: usize) -> usize {
    while input
        .get(pos)
        .is_some_and(|b| matches!(b, b' ' | b'\n' | b'\r' | b'\t'))
    {
        pos += 1;
    }
    pos
}

fn scan_string(input: &[u8], start: usize) -> Result<usize, ()> {
    if input.get(start) != Some(&b'"') {
        return Err(());
    }
    let mut pos = start + 1;
    while let Some(byte) = input.get(pos).copied() {
        match byte {
            b'"' => return Ok(pos + 1),
            b'\\' => {
                pos += 2;
                if input.get(pos - 1).is_none() {
                    return Err(());
                }
            }
            0..=0x1f => return Err(()),
            _ => pos += 1,
        }
    }
    Err(())
}

fn key_kind(input: &[u8], start: usize, end: usize) -> Result<JsonKey, ()> {
    let raw = input
        .get(start + 1..end.checked_sub(1).ok_or(())?)
        .ok_or(())?;
    let matches_key = |key: &str| raw == key.as_bytes();
    let decoded = || serde_json::from_slice::<String>(&input[start..end]).map_err(|_| ());
    if matches_key("model") {
        return Ok(JsonKey::Model);
    }
    if matches_key("cachedContent") {
        return Ok(JsonKey::CachedContent);
    }
    if matches_key("generateContentRequest") {
        return Ok(JsonKey::GenerateContentRequest);
    }
    if matches_key("setup") {
        return Ok(JsonKey::Setup);
    }
    if matches_key("cached_content") {
        return Ok(JsonKey::SnakeCachedContent);
    }
    if matches_key("generate_content_request") {
        return Ok(JsonKey::SnakeGenerateContentRequest);
    }
    if matches_key("serviceTier") {
        return Ok(JsonKey::ServiceTier);
    }
    if matches_key("service_tier") {
        return Ok(JsonKey::SnakeServiceTier);
    }
    if matches_key("contents") {
        return Ok(JsonKey::Contents);
    }
    if matches_key("role") {
        return Ok(JsonKey::Role);
    }
    if raw.contains(&b'\\') {
        return Ok(match decoded()?.as_str() {
            "model" => JsonKey::Model,
            "cachedContent" => JsonKey::CachedContent,
            "generateContentRequest" => JsonKey::GenerateContentRequest,
            "setup" => JsonKey::Setup,
            "cached_content" => JsonKey::SnakeCachedContent,
            "generate_content_request" => JsonKey::SnakeGenerateContentRequest,
            "serviceTier" => JsonKey::ServiceTier,
            "service_tier" => JsonKey::SnakeServiceTier,
            "contents" => JsonKey::Contents,
            "role" => JsonKey::Role,
            _ => JsonKey::Other,
        });
    }
    Ok(JsonKey::Other)
}

fn key_bit(key: JsonKey) -> Option<u8> {
    match key {
        JsonKey::Model => Some(1),
        JsonKey::CachedContent => Some(2),
        JsonKey::GenerateContentRequest => Some(4),
        JsonKey::Setup => Some(8),
        JsonKey::ServiceTier => Some(16),
        JsonKey::SnakeServiceTier => Some(32),
        JsonKey::SnakeCachedContent
        | JsonKey::SnakeGenerateContentRequest
        | JsonKey::Contents
        | JsonKey::Role
        | JsonKey::Other => None,
    }
}

const MAX_JSON_DEPTH: usize = 64;

/// `envelope` marks an object whose fields the proxy reads. There the snake_case
/// spelling of a field is the same field, and giving both is ambiguous. Anywhere
/// else, such as in tool arguments, it is opaque data.
fn scan_value(
    input: &[u8],
    start: usize,
    depth: usize,
    envelope: bool,
) -> Result<(JsonNode, usize), ()> {
    let start = skip_ws(input, start);
    let byte = *input.get(start).ok_or(())?;
    if byte == b'"' {
        let end = scan_string(input, start)?;
        return Ok((
            JsonNode {
                start,
                end,
                object: None,
                array: None,
            },
            end,
        ));
    }
    if byte == b'{' {
        if depth >= MAX_JSON_DEPTH {
            return Err(());
        }
        let mut pos = skip_ws(input, start + 1);
        let retain_object = depth <= 2;
        let mut fields = Vec::new();
        let mut seen = 0u8;
        if input.get(pos) == Some(&b'}') {
            return Ok((
                JsonNode {
                    start,
                    end: pos + 1,
                    object: retain_object.then_some(fields),
                    array: None,
                },
                pos + 1,
            ));
        }
        loop {
            let key_start = pos;
            let key_end = scan_string(input, pos)?;
            let key = match key_kind(input, pos, key_end)? {
                JsonKey::SnakeCachedContent if envelope => JsonKey::CachedContent,
                JsonKey::SnakeGenerateContentRequest if envelope => JsonKey::GenerateContentRequest,
                key => key,
            };
            pos = skip_ws(input, key_end);
            if input.get(pos) != Some(&b':') {
                return Err(());
            }
            let child_envelope = matches!(key, JsonKey::GenerateContentRequest | JsonKey::Setup);
            let (node, end) = scan_value(input, pos + 1, depth + 1, child_envelope)?;
            if let Some(bit) = key_bit(key) {
                if seen & bit != 0 {
                    return Err(());
                }
                seen |= bit;
            }
            if retain_object {
                fields.push(JsonField {
                    key,
                    key_start,
                    node,
                });
            }
            pos = skip_ws(input, end);
            match input.get(pos) {
                Some(b',') => {
                    pos = skip_ws(input, pos + 1);
                }
                Some(b'}') => {
                    return Ok((
                        JsonNode {
                            start,
                            end: pos + 1,
                            object: retain_object.then_some(fields),
                            array: None,
                        },
                        pos + 1,
                    ));
                }
                _ => return Err(()),
            }
        }
    }
    if byte == b'[' {
        if depth >= MAX_JSON_DEPTH {
            return Err(());
        }
        let retain_array = depth <= 1;
        let mut items = Vec::new();
        let mut pos = skip_ws(input, start + 1);
        if input.get(pos) == Some(&b']') {
            return Ok((
                JsonNode {
                    start,
                    end: pos + 1,
                    object: None,
                    array: retain_array.then_some(items),
                },
                pos + 1,
            ));
        }
        loop {
            let (item, end) = scan_value(input, pos, depth + 1, false)?;
            if retain_array {
                items.push(item);
            }
            pos = skip_ws(input, end);
            match input.get(pos) {
                Some(b',') => pos = skip_ws(input, pos + 1),
                Some(b']') => {
                    return Ok((
                        JsonNode {
                            start,
                            end: pos + 1,
                            object: None,
                            array: retain_array.then_some(items),
                        },
                        pos + 1,
                    ));
                }
                _ => return Err(()),
            }
        }
    }
    let mut end = start;
    while input
        .get(end)
        .is_some_and(|b| !matches!(b, b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t'))
    {
        end += 1;
    }
    if end == start {
        return Err(());
    }
    Ok((
        JsonNode {
            start,
            end,
            object: None,
            array: None,
        },
        end,
    ))
}

fn replacement_model(cfg: &VertexUpstreamConfig, value: &str) -> Result<Vec<u8>, ()> {
    let model = model_id(value).map_err(|_| ())?;
    serde_json::to_vec(&live_model_name(cfg, model)).map_err(|_| ())
}

fn replace_spans(input: Vec<u8>, mut spans: Vec<(usize, usize, Vec<u8>)>) -> Vec<u8> {
    if spans.is_empty() {
        return input;
    }
    spans.sort_by_key(|(start, end, _)| (*start, *end));
    let added: usize = spans.iter().map(|(_, _, r)| r.len()).sum();
    let removed: usize = spans.iter().map(|(s, e, _)| e.saturating_sub(*s)).sum();
    let capacity = input.len().saturating_add(added).saturating_sub(removed);
    let mut out = Vec::with_capacity(capacity);
    let mut cursor = 0usize;
    for (start, end, replacement) in spans {
        if let Some(prefix) = input.get(cursor..start) {
            out.extend_from_slice(prefix);
        }
        out.extend_from_slice(&replacement);
        cursor = end;
    }
    if let Some(tail) = input.get(cursor..) {
        out.extend_from_slice(tail);
    }
    out
}

fn validate_json_object(input: &[u8]) -> Result<(), ()> {
    let mut iter = sonic_rs::to_object_iter(input);
    for entry in &mut iter {
        entry.map_err(|_| ())?;
    }
    Ok(())
}

pub fn rewrite_cached_create(
    body: &Bytes,
    cfg: &VertexUpstreamConfig,
) -> Result<Bytes, VertexRouteError> {
    let root = scan_json(body).map_err(|_| VertexRouteError::InvalidBody)?;
    validate_json_object(body).map_err(|_| VertexRouteError::InvalidBody)?;
    let model = root
        .object_field(JsonKey::Model)
        .ok_or(VertexRouteError::InvalidBody)?;
    let value = string_value(body, &model.node).ok_or(VertexRouteError::InvalidBody)?;
    if !value.starts_with("models/") {
        return Err(VertexRouteError::InvalidBody);
    }
    let replacement = replacement_model(cfg, &value).map_err(|_| VertexRouteError::InvalidBody)?;
    Ok(Bytes::from(replace_spans(
        body.to_vec(),
        vec![(model.node.start, model.node.end, replacement)],
    )))
}

fn classify_vertex_service_tier(raw: &[u8], node: &JsonNode) -> VertexServiceTierAction {
    if raw
        .get(node.start..node.end)
        .is_some_and(|slice| slice == b"null")
    {
        return VertexServiceTierAction::StripOnly;
    }
    let Some(value) = string_value(raw, node) else {
        return VertexServiceTierAction::Unsupported;
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "priority" => VertexServiceTierAction::Header("priority"),
        "flex" => VertexServiceTierAction::Header("flex"),
        "" | "standard" | "standard_only" | "unspecified" | "service_tier_unspecified" => {
            VertexServiceTierAction::StripOnly
        }
        _ => VertexServiceTierAction::Unsupported,
    }
}

fn append_field_removal_spans(
    obj_node: &JsonNode,
    fields: &[JsonField],
    removed: &[bool],
    spans: &mut Vec<(usize, usize, Vec<u8>)>,
) {
    let Some(first_kept) = removed.iter().position(|is_removed| !*is_removed) else {
        // Every field in the object is removed; preserve empty `{}`.
        spans.push((obj_node.start + 1, obj_node.end - 1, Vec::new()));
        return;
    };
    for (idx, is_removed) in removed.iter().enumerate() {
        if !*is_removed {
            continue;
        }
        if idx < first_kept {
            spans.push((fields[idx].key_start, fields[idx + 1].key_start, Vec::new()));
        } else {
            spans.push((fields[idx - 1].node.end, fields[idx].node.end, Vec::new()));
        }
    }
}

fn append_missing_content_role_spans(
    fields: &[JsonField],
    spans: &mut Vec<(usize, usize, Vec<u8>)>,
) {
    let Some(contents_field) = fields.iter().find(|field| field.key == JsonKey::Contents) else {
        return;
    };
    let Some(items) = contents_field.node.array.as_ref() else {
        return;
    };
    for item in items {
        let Some(item_fields) = item.object.as_ref() else {
            continue;
        };
        if item_fields.iter().any(|field| field.key == JsonKey::Role) {
            continue;
        }
        let prefix: &[u8] = if item_fields.is_empty() {
            br#""role":"user""#
        } else {
            br#""role":"user","#
        };
        spans.push((item.start + 1, item.start + 1, prefix.to_vec()));
    }
}

fn collect_object_rewrites(
    raw: &[u8],
    obj_node: &JsonNode,
    fields: &[JsonField],
    cfg: &VertexUpstreamConfig,
    route: VertexRoute,
    spans: &mut Vec<(usize, usize, Vec<u8>)>,
) -> Result<Option<&'static str>, ()> {
    if matches!(route, VertexRoute::Count)
        && let Some(model) = fields.iter().find(|field| field.key == JsonKey::Model)
        && let Some(value) = string_value(raw, &model.node)
    {
        spans.push((
            model.node.start,
            model.node.end,
            replacement_model(cfg, &value)?,
        ));
    }
    if let Some(cache) = fields
        .iter()
        .find(|field| field.key == JsonKey::CachedContent)
    {
        if let Some(value) = string_value(raw, &cache.node) {
            let id = value.strip_prefix("cachedContents/").ok_or(())?;
            if id.is_empty() || id.contains('/') || id.contains('%') {
                return Err(());
            }
            let full = match &cfg.target {
                VertexTarget::Regional {
                    project_id,
                    location,
                } => format!("projects/{project_id}/locations/{location}/cachedContents/{id}"),
                VertexTarget::Express => return Err(()),
            };
            spans.push((
                cache.node.start,
                cache.node.end,
                serde_json::to_vec(&full).map_err(|_| ())?,
            ));
        } else if raw
            .get(cache.node.start..cache.node.end)
            .is_some_and(|v| v == b"null")
        {
            // Null cache references are forwarded unchanged.
        } else {
            return Err(());
        }
    }

    if matches!(route, VertexRoute::Generate | VertexRoute::Stream) {
        append_missing_content_role_spans(fields, spans);
    }

    // Vertex AI rejects Gemini Developer API `serviceTier` / `service_tier` body
    // values on both v1 and v1beta1 and instead uses the
    // `X-Vertex-AI-LLM-Shared-Request-Type` HTTP header for Priority / Flex PayGo.
    let snake_idx = fields
        .iter()
        .position(|field| field.key == JsonKey::SnakeServiceTier);
    let camel_idx = fields
        .iter()
        .position(|field| field.key == JsonKey::ServiceTier);
    let mut shared_request_type = None;
    if let Some(primary_idx) = snake_idx.or(camel_idx) {
        let action = classify_vertex_service_tier(raw, &fields[primary_idx].node);
        match action {
            VertexServiceTierAction::Header(header) => {
                if matches!(route, VertexRoute::Generate | VertexRoute::Stream) {
                    shared_request_type = Some(header);
                }
                let mut removed = vec![false; fields.len()];
                if let Some(idx) = snake_idx {
                    removed[idx] = true;
                }
                if let Some(idx) = camel_idx {
                    removed[idx] = true;
                }
                append_field_removal_spans(obj_node, fields, &removed, spans);
            }
            VertexServiceTierAction::StripOnly => {
                let mut removed = vec![false; fields.len()];
                if let Some(idx) = snake_idx {
                    removed[idx] = true;
                }
                if let Some(idx) = camel_idx {
                    removed[idx] = true;
                }
                append_field_removal_spans(obj_node, fields, &removed, spans);
            }
            VertexServiceTierAction::Unsupported => {}
        }
    }
    Ok(shared_request_type)
}

pub fn rewrite_cached_reference(
    body: &Bytes,
    cfg: &VertexUpstreamConfig,
    route: VertexRoute,
) -> Result<Bytes, VertexRouteError> {
    rewrite_request_body_inner(body, cfg, route)
        .map(|rewritten| rewritten.body)
        .map_err(|_| VertexRouteError::InvalidBody)
}

fn rewrite_request_body_inner(
    body: &Bytes,
    cfg: &VertexUpstreamConfig,
    route: VertexRoute,
) -> Result<VertexBodyRewrite, ()> {
    let raw = body.as_ref();
    let has_cache = raw
        .windows(b"cachedContent".len())
        .any(|w| w == b"cachedContent");
    let has_wrapper = raw
        .windows(b"generateContentRequest".len())
        .any(|w| w == b"generateContentRequest");
    let has_escaped_key = raw.windows(2).any(|w| w == b"\\u");
    let has_snake_alias = raw
        .windows(b"cached_content".len())
        .any(|w| w == b"cached_content")
        || raw
            .windows(b"generate_content_request".len())
            .any(|w| w == b"generate_content_request");
    let has_count_model = matches!(route, VertexRoute::Count)
        && raw.windows(b"\"model\"".len()).any(|w| w == b"\"model\"");
    let has_service_tier = raw
        .windows(b"serviceTier".len())
        .any(|w| w == b"serviceTier")
        || raw
            .windows(b"service_tier".len())
            .any(|w| w == b"service_tier");
    let has_contents = matches!(route, VertexRoute::Generate | VertexRoute::Stream)
        && raw.windows(b"contents".len()).any(|w| w == b"contents");
    let needs_strict_validation = has_cache
        || has_wrapper
        || has_escaped_key
        || has_count_model
        || has_snake_alias
        || has_service_tier;
    if !needs_strict_validation && !has_contents {
        return Ok(VertexBodyRewrite {
            body: body.clone(),
            shared_request_type: None,
        });
    }
    let root = scan_json(body).map_err(|_| ())?;
    if needs_strict_validation {
        validate_json_object(raw)?;
    }
    let sole_wrapper = matches!(route, VertexRoute::Count)
        && root.object.as_ref().is_some_and(|fields| fields.len() == 1)
        && root.object_field(JsonKey::GenerateContentRequest).is_some();
    if sole_wrapper {
        let target = root
            .object_field(JsonKey::GenerateContentRequest)
            .ok_or(())?
            .node
            .clone();
        if target.object.is_none() {
            return Err(());
        }
        // Re-run against the extracted object so the wrapper is removed while preserving its bytes.
        let inner = target.start..target.end;
        let inner_raw = &raw[inner.clone()];
        let mut nested_spans = Vec::new();
        let nested = scan_json(inner_raw).map_err(|_| ())?;
        if let Some(object) = nested.object.as_ref() {
            collect_object_rewrites(inner_raw, &nested, object, cfg, route, &mut nested_spans)?;
        }
        return Ok(VertexBodyRewrite {
            body: Bytes::from(replace_spans(inner_raw.to_vec(), nested_spans)),
            shared_request_type: None,
        });
    }

    let mut spans = Vec::new();
    let mut shared_request_type = None;
    if let Some(object) = root.object.as_ref() {
        shared_request_type = collect_object_rewrites(raw, &root, object, cfg, route, &mut spans)?;
    }
    if let Some(nested_field) = root.object_field(JsonKey::GenerateContentRequest)
        && let Some(nested) = nested_field.node.object.as_ref()
    {
        collect_object_rewrites(raw, &nested_field.node, nested, cfg, route, &mut spans)?;
    }
    if spans.is_empty() {
        return Ok(VertexBodyRewrite {
            body: body.clone(),
            shared_request_type,
        });
    }
    if !needs_strict_validation {
        validate_json_object(raw)?;
    }
    let out = replace_spans(raw.to_vec(), spans);
    Ok(VertexBodyRewrite {
        body: Bytes::from(out),
        shared_request_type,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cc_lb_domain::VertexApiVersion;

    fn regional() -> VertexUpstreamConfig {
        VertexUpstreamConfig {
            target: VertexTarget::Regional {
                project_id: "demo-project".into(),
                location: "us-central1".into(),
            },
            api_version: VertexApiVersion::V1Beta1,
            fallback_locations: Vec::new(),
        }
    }

    #[test]
    fn qa_url_1_regional_path_host_and_version() {
        let (route, model) =
            ingress_path("/v1beta/models/gemini-2.5-flash:generateContent").unwrap();
        let query = route_query(
            &Url::parse("https://example.test/?key=bad&alt=json").unwrap(),
            route,
        );
        let url = build_url(&regional(), None, route, model, &query).unwrap();
        assert_eq!(
            url.as_str(),
            "https://us-central1-aiplatform.googleapis.com/v1beta1/projects/demo-project/locations/us-central1/publishers/google/models/gemini-2.5-flash:generateContent?alt=json"
        );
    }

    #[test]
    fn qa_url_2_stream_adds_sse_and_retains_only_alt() {
        let (route, model) =
            ingress_path("/gemini/v1/models/gemini:streamGenerateContent").unwrap();
        let query = route_query(&Url::parse("https://example.test/?foo=x").unwrap(), route);
        assert_eq!(query, "alt=sse");
        let url = build_url(&regional(), None, route, model, &query).unwrap();
        assert_eq!(url.query(), Some("alt=sse"));
    }

    #[test]
    fn qa_url_4_hostile_model_fails_before_credential() {
        assert!(ingress_path("/v1/models/../models/tunedModels/x:generateContent").is_err());
        assert!(ingress_path("/v1/models/a%2Fb:generateContent").is_err());
        assert!(model_id(".").is_err());
        assert!(model_id("..").is_err());
        assert!(model_id("_x").is_err());
        assert!(
            rewrite_live_setup_model(
                br#"{"setup":{"model":"models/a"},"setup":{"model":"models/b"}}"#,
                &regional()
            )
            .is_err()
        );
    }

    #[test]
    fn qa_45_snake_case_fields_are_rewritten_under_their_own_names() {
        const CACHE: &str = "projects/demo-project/locations/us-central1/cachedContents/x";
        const MODEL: &str =
            "projects/demo-project/locations/us-central1/publishers/google/models/gemini";
        let rewrite = |body: &str, route| {
            rewrite_cached_reference(&Bytes::from(body.to_owned()), &regional(), route)
        };
        assert_eq!(
            rewrite(
                r#"{"cached_content":"cachedContents/x"}"#,
                VertexRoute::Generate
            )
            .unwrap(),
            format!(r#"{{"cached_content":"{CACHE}"}}"#)
        );
        assert_eq!(
            rewrite(
                r#"{"generate_content_request":{"model":"models/gemini","cached_content":"cachedContents/x"}}"#,
                VertexRoute::Count
            )
            .unwrap(),
            format!(r#"{{"model":"{MODEL}","cached_content":"{CACHE}"}}"#)
        );
        assert_eq!(
            rewrite(
                r#"{"generate_content_request":{"cached\u005fcontent":"cachedContents/x"},"other":1}"#,
                VertexRoute::Count
            )
            .unwrap(),
            format!(
                r#"{{"generate_content_request":{{"cached\u005fcontent":"{CACHE}"}},"other":1}}"#
            )
        );
        for ambiguous in [
            r#"{"cachedContent":"cachedContents/x","cached_content":"cachedContents/x"}"#,
            r#"{"generateContentRequest":{},"generate_content_request":{}}"#,
            r#"{"generateContentRequest":{"cachedContent":null,"cached_content":null}}"#,
        ] {
            assert_eq!(
                rewrite(ambiguous, VertexRoute::Count),
                Err(VertexRouteError::InvalidBody),
                "{ambiguous}"
            );
        }
        // Tool arguments are the client's own data.
        let opaque = r#"{"contents":[{"role":"user","parts":[{"functionCall":{"args":{"cachedContent":"a","cached_content":"b"}}}]}]}"#;
        assert_eq!(rewrite(opaque, VertexRoute::Generate).unwrap(), opaque);
    }

    #[test]
    fn qa_47_live_model_names_of_both_addresses() {
        let read =
            |value| live_model_ref(value).map(|found| (found.model, found.target, found.publisher));
        assert_eq!(read("m-1"), Ok(("m-1", None, false)));
        assert_eq!(read("models/m-1"), Ok(("m-1", None, false)));
        assert_eq!(
            read("publishers/google/models/m-1"),
            Ok(("m-1", None, true))
        );
        assert_eq!(
            read("projects/p/locations/us/publishers/google/models/m-1"),
            Ok(("m-1", Some(("p", "us")), true))
        );
        for invalid in [
            "",
            "models/",
            "publishers/google/models/",
            "publishers/google/models/models/m-1",
            "publishers/other/models/m-1",
            "projects/p/locations/us/models/m-1",
            "projects/p/locations/us",
            "projects//locations/us/publishers/google/models/m-1",
            "projects/p/locations//publishers/google/models/m-1",
            "projects/p/zones/us/publishers/google/models/m-1",
            "projects/p/locations/us/publishers/google/models/../m-1",
        ] {
            assert!(read(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn qa_47_live_setup_accepts_the_vertex_model_names() {
        for name in [
            "publishers/google/models/gemini",
            "projects/demo-project/locations/us-central1/publishers/google/models/gemini",
        ] {
            let frame = format!(r#"{{"setup":{{"model":"{name}","tools":[]}}}}"#);
            assert_eq!(
                rewrite_live_setup_model(frame.as_bytes(), &regional())
                    .unwrap()
                    .unwrap(),
                r#"{"setup":{"model":"projects/demo-project/locations/us-central1/publishers/google/models/gemini","tools":[]}}"#
            );
        }
    }

    #[test]
    fn qa_body_2_cached_content_rewrites_and_rejects_duplicates() {
        let cfg = regional();
        let body = Bytes::from_static(br#"{"cachedContent":"cachedContents/abc","contents":[]}"#);
        let rewritten = rewrite_cached_reference(&body, &cfg, VertexRoute::Generate).unwrap();
        assert_eq!(
            rewritten.as_ref(),
            br#"{"cachedContent":"projects/demo-project/locations/us-central1/cachedContents/abc","contents":[]}"#
        );
        let duplicate = Bytes::from_static(
            br#"{"cachedContent":"cachedContents/a","cachedContent":"cachedContents/b"}"#,
        );
        assert!(rewrite_cached_reference(&duplicate, &cfg, VertexRoute::Generate).is_err());
    }

    #[test]
    fn qa_body_3_count_wrapper_flattens_only_sole_wrapper() {
        let cfg = regional();
        let body = Bytes::from_static(
            br#"{"generateContentRequest":{"model":"models/gemini","cachedContent":"cachedContents/abc"}}"#,
        );
        let rewritten = rewrite_cached_reference(&body, &cfg, VertexRoute::Count).unwrap();
        assert_eq!(
            rewritten.as_ref(),
            br#"{"model":"projects/demo-project/locations/us-central1/publishers/google/models/gemini","cachedContent":"projects/demo-project/locations/us-central1/cachedContents/abc"}"#
        );
        let mixed = Bytes::from_static(
            br#"{"generateContentRequest":{"cachedContent":"cachedContents/abc"},"other":1}"#,
        );
        assert_eq!(
            rewrite_cached_reference(&mixed, &cfg, VertexRoute::Count)
                .unwrap()
                .as_ref(),
            br#"{"generateContentRequest":{"cachedContent":"projects/demo-project/locations/us-central1/cachedContents/abc"},"other":1}"#
        );
    }

    #[test]
    fn qa_live_2_rewrites_only_setup_model_for_text_and_binary_payloads() {
        let cfg = regional();
        let frame =
            br#"{"setup":{"model":"models/gemini","generationConfig":{"temperature":0.1}}}"#;
        let rewritten = rewrite_live_setup_model(frame, &cfg).unwrap().unwrap();
        assert_eq!(
            rewritten.as_ref(),
            br#"{"setup":{"model":"projects/demo-project/locations/us-central1/publishers/google/models/gemini","generationConfig":{"temperature":0.1}}}"#
        );
        assert!(
            rewrite_live_setup_model(br#"{"setup":{"generationConfig":{}}}"#, &cfg)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn qa_url_5_base_url_override_is_origin_only() {
        let base = Url::parse("https://proxy.example.test/prefix?secret=1").unwrap();
        let (route, model) = ingress_path("/v1/models/gemini:generateContent").unwrap();
        let url = build_url(&regional(), Some(&base), route, model, "").unwrap();
        assert_eq!(
            url.as_str(),
            "https://proxy.example.test/v1beta1/projects/demo-project/locations/us-central1/publishers/google/models/gemini:generateContent"
        );
        let live = vertex_live_target(&regional(), Some(&base)).unwrap();
        assert_eq!(
            live.as_str(),
            "wss://proxy.example.test/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent"
        );
    }

    #[test]
    fn qa_body_2_cached_create_rejects_invalid_json_grammar() {
        assert!(
            rewrite_cached_create(
                &Bytes::from_static(br#"{"model":"models/gemini","#),
                &regional()
            )
            .is_err()
        );
    }

    #[test]
    fn qa_sec_1_live_target_uses_fixed_path_without_query() {
        let target = vertex_live_target(&regional(), None).unwrap();
        assert_eq!(
            target.as_str(),
            "wss://us-central1-aiplatform.googleapis.com/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent"
        );
    }

    #[test]
    fn qa_url_3_route_allowlists_drop_credentials_and_unrelated_queries() {
        let (route, _) = ingress_path("/v1/models").unwrap();
        let url = Url::parse(
            "https://example.test/?pageSize=10&pageToken=next&key=secret&access_token=secret&alt=sse",
        )
        .unwrap();
        assert_eq!(route_query(&url, route), "pageSize=10&pageToken=next");
    }

    #[test]
    fn qa_url_5_origin_is_rebuilt_from_validated_target() {
        let cfg = VertexUpstreamConfig {
            target: VertexTarget::Regional {
                project_id: "demo-project".into(),
                location: "eu".into(),
            },
            api_version: VertexApiVersion::V1,
            fallback_locations: Vec::new(),
        };
        let (route, model) = ingress_path("/v1/models/gemini:generateContent").unwrap();
        let url = build_url(&cfg, None, route, model, "").unwrap();
        assert_eq!(
            url.as_str(),
            "https://aiplatform.eu.rep.googleapis.com/v1/projects/demo-project/locations/eu/publishers/google/models/gemini:generateContent"
        );
    }

    #[test]
    fn qa_url_6_scoped_and_unscoped_ingress_have_same_vertex_route() {
        let cfg = regional();
        let (a, am) = ingress_path("/v1beta/models/gemini:generateContent").unwrap();
        let (b, bm) = ingress_path("/gemini/v1beta/models/gemini:generateContent").unwrap();
        assert_eq!(
            build_url(&cfg, None, a, am, "").unwrap(),
            build_url(&cfg, None, b, bm, "").unwrap()
        );
    }

    #[test]
    fn qa_body_1_ordinary_body_is_unchanged_without_copying() {
        let cfg = regional();
        let body =
            Bytes::from_static(br#"{"contents":[{"role":"user","parts":[{"text":"hello"}]}]}"#);
        let rewritten = rewrite_cached_reference(&body, &cfg, VertexRoute::Generate).unwrap();
        assert_eq!(rewritten.as_ref(), body.as_ref());
        assert_eq!(rewritten.as_ptr(), body.as_ptr());
    }

    #[test]
    fn qa_body_4_cached_create_rewrites_only_model_bytes() {
        let cfg = regional();
        let body = Bytes::from_static(
            br#"{"model":"models/gemini","displayName":"cache","contents":[{"parts":[{"text":"x"}]}]}"#,
        );
        let rewritten = rewrite_cached_create(&body, &cfg).unwrap();
        assert_eq!(
            rewritten.as_ref(),
            br#"{"model":"projects/demo-project/locations/us-central1/publishers/google/models/gemini","displayName":"cache","contents":[{"parts":[{"text":"x"}]}]}"#
        );
    }

    #[test]
    fn qa_live_1_target_uses_versioned_vertex_live_endpoint() {
        let target = vertex_live_target(&regional(), None).unwrap();
        assert_eq!(target.scheme(), "wss");
        assert!(target.path().contains("aiplatform.v1beta1.LlmBidiService"));
    }

    #[test]
    fn qa_live_3_express_target_builds_a_supported_live_resource() {
        let cfg = VertexUpstreamConfig {
            target: VertexTarget::Express,
            api_version: VertexApiVersion::V1Beta1,
            fallback_locations: Vec::new(),
        };
        assert!(matches!(cfg.target, VertexTarget::Express));
        assert!(vertex_live_target(&cfg, None).is_ok());
    }

    #[test]
    fn qa_live_4_setup_rewrite_is_single_attempt_and_deterministic() {
        let cfg = regional();
        let frame = br#"{"setup":{"model":"models/gemini"}}"#;
        let expected =
            br#"{"setup":{"model":"projects/demo-project/locations/us-central1/publishers/google/models/gemini"}}"#;
        assert_eq!(
            rewrite_live_setup_model(frame, &cfg).unwrap().as_deref(),
            Some(expected.as_slice())
        );
        assert_eq!(
            rewrite_live_setup_model(br#"{"toolCall":{"id":"call-1"}}"#, &cfg).unwrap(),
            None
        );
        assert_eq!(
            rewrite_live_setup_model(frame, &cfg).unwrap().as_deref(),
            Some(expected.as_slice())
        );
    }

    #[test]
    fn qa_live_5_setup_without_model_is_forwarded_unchanged() {
        let cfg = regional();
        assert_eq!(
            rewrite_live_setup_model(br#"{"setup":{"generationConfig":{}}}"#, &cfg).unwrap(),
            None
        );
    }

    #[test]
    fn qa_sec_4_invalid_resource_url_is_never_forwarded() {
        assert!(ingress_path("/v1/models/gemini%2f..%2fsecret:generateContent").is_err());
        assert!(ingress_path("/v1/models/gemini@evil:generateContent").is_err());
    }

    #[test]
    fn qa_sec_6_resource_names_fail_closed_for_model_and_cache_smuggling() {
        assert!(model_id("tunedModels/gemini").is_err());
        assert!(model_id("models/gemini/../other").is_err());
        let body = Bytes::from_static(br#"{"cachedContent":{"name":"cachedContents/x"}}"#);
        assert!(rewrite_cached_reference(&body, &regional(), VertexRoute::Generate).is_err());
    }

    #[test]
    fn qa_sec_7_deep_json_bodies_fail_cleanly() {
        fn deeply_nested(prefix: &[u8], suffix: &[u8]) -> Bytes {
            let mut body = Vec::with_capacity(prefix.len() + 200_000 + suffix.len());
            body.extend_from_slice(prefix);
            body.extend(std::iter::repeat_n(b'[', 100_000));
            body.extend(std::iter::repeat_n(b']', 100_000));
            body.extend_from_slice(suffix);
            Bytes::from(body)
        }

        let cfg = regional();
        let create = deeply_nested(br#"{"model":"models/gemini","contents":"#, br#"}"#);
        assert!(rewrite_cached_create(&create, &cfg).is_err());

        let reference = deeply_nested(
            br#"{"cachedContent":"cachedContents/cache","contents":"#,
            br#"}"#,
        );
        assert!(rewrite_cached_reference(&reference, &cfg, VertexRoute::Generate).is_err());

        let live = deeply_nested(
            br#"{"setup":{"model":"models/gemini","generationConfig":"#,
            br#"}}"#,
        );
        assert!(rewrite_live_setup_model(&live, &cfg).is_err());
    }

    #[test]
    fn qa_body_7_nested_tool_args_allow_snake_case_aliases() {
        let body = Bytes::from_static(
            br#"{"contents":[{"role":"user","parts":[{"functionCall":{"args":{"cached_content":"opaque"}}}]}]}"#,
        );
        assert_eq!(
            rewrite_cached_reference(&body, &regional(), VertexRoute::Generate)
                .unwrap()
                .as_ref(),
            body.as_ref()
        );
    }

    #[test]
    fn qa_body_8_missing_content_role_defaults_to_user_on_generate() {
        let cfg = regional();
        let body = Bytes::from_static(
            br#"{"contents":[{"parts":[{"text":"hello"}]},{"role":"model","parts":[{"text":"hi"}]},{}]}"#,
        );
        let rewritten = rewrite_request_body(&body, &cfg, VertexRoute::Generate).unwrap();
        assert_eq!(
            rewritten.body.as_ref(),
            br#"{"contents":[{"role":"user","parts":[{"text":"hello"}]},{"role":"model","parts":[{"text":"hi"}]},{"role":"user"}]}"#
        );
        assert_eq!(rewritten.shared_request_type, None);
    }

    #[test]
    fn qa_body_9_service_tier_translates_to_vertex_header_and_strips_body_field() {
        let cfg = regional();
        for (input, expected_header) in [
            (
                br#"{"serviceTier":"priority","contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#.as_slice(),
                Some("priority"),
            ),
            (
                br#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}],"service_tier":"PRIORITY"}"#.as_slice(),
                Some("priority"),
            ),
            (
                br#"{"contents":[{"role":"user","parts":[{"text":"hi"}]}],"serviceTier":"flex","generationConfig":{"maxOutputTokens":8}}"#.as_slice(),
                Some("flex"),
            ),
            (
                br#"{"service_tier":"priority","serviceTier":"flex","contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#.as_slice(),
                Some("priority"),
            ),
            (
                br#"{"service_tier":"standard","contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#.as_slice(),
                None,
            ),
            (
                br#"{"serviceTier":"UNSPECIFIED","contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#.as_slice(),
                None,
            ),
            (
                br#"{"serviceTier":null,"contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#.as_slice(),
                None,
            ),
            (
                br#"{"\u0073erviceTier":"priority","contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#.as_slice(),
                Some("priority"),
            ),
        ] {
            let rewritten =
                rewrite_request_body(&Bytes::copy_from_slice(input), &cfg, VertexRoute::Generate)
                    .expect("serviceTier rewrite succeeds");
            assert_eq!(rewritten.shared_request_type, expected_header);
            let parsed: serde_json::Value =
                serde_json::from_slice(&rewritten.body).expect("valid JSON output");
            assert!(parsed.get("serviceTier").is_none(), "body={parsed}");
            assert!(parsed.get("service_tier").is_none(), "body={parsed}");
            assert!(parsed.get("contents").is_some(), "body={parsed}");
        }

        // Unknown / unsupported serviceTier is NOT silently downgraded.
        let unknown = Bytes::from_static(
            br#"{"serviceTier":"batch","contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#,
        );
        let rewritten = rewrite_request_body(&unknown, &cfg, VertexRoute::Generate).unwrap();
        assert_eq!(rewritten.shared_request_type, None);
        assert_eq!(rewritten.body.as_ref(), unknown.as_ref());

        // CountTokens strips serviceTier without setting the PayGo header.
        let count_body = Bytes::from_static(
            br#"{"generateContentRequest":{"model":"models/gemini-4-neon","serviceTier":"priority","contents":[{"role":"user","parts":[{"text":"hi"}]}]}}"#,
        );
        let rewritten = rewrite_request_body(&count_body, &cfg, VertexRoute::Count).unwrap();
        assert_eq!(rewritten.shared_request_type, None);
        let parsed: serde_json::Value = serde_json::from_slice(&rewritten.body).unwrap();
        assert!(parsed.get("serviceTier").is_none());
        assert_eq!(
            parsed["model"].as_str(),
            Some(
                "projects/demo-project/locations/us-central1/publishers/google/models/gemini-4-neon"
            )
        );
    }

    #[test]
    fn publisher_model_rejection_must_name_the_requested_model() {
        const LIVE: &str = "Publisher model `projects/project-123456/locations/global/publishers/google/models/gemini-transcribe-live-1";
        let model = "gemini-transcribe-live-1";
        for message in [
            "Publisher Model `publishers/google/models/gemini-transcribe-live-1` is not found.",
            "Publisher Model `projects/p/locations/us/publishers/google/models/gemini-transcribe-live-1` was not found or your project does not have access to it.",
            LIVE,
        ] {
            assert!(rejects_publisher_model(message, model), "{message}");
        }
        for message in [
            "",
            "Publisher Model `publishers/google/models/gemini-transcribe-live-10` is not found.",
            "Publisher Model `publishers/google/models/gemini-transcribe-live` is not found.",
            "Publisher Model `publishers/google/models/gemini-transcribe",
            "Cached content for publishers/google/models/gemini-transcribe-live-1 is not found.",
            "Requested entity was not found.",
        ] {
            assert!(!rejects_publisher_model(message, model), "{message}");
        }
    }

    #[test]
    fn publisher_model_rejection_accepts_a_reason_cut_at_the_close_frame_limit() {
        let model = "gemini-transcribe-live-1";
        let full = format!(
            "Publisher model `projects/project-with-a-long-name-123/locations/europe-west4/publishers/google/models/{model}` was not found"
        );
        let cut = &full[..123];
        assert!(!cut.contains(model), "the fixture must cut the model name");
        assert!(rejects_publisher_model(cut, model));
        assert!(!rejects_publisher_model(cut, "claude-9"));
        assert!(!rejects_publisher_model(&full[..110], model));
    }
}
