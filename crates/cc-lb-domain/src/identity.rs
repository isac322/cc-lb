use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Authenticated caller identity used for quota, audit, and routing decisions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Principal {
    /// Stable principal identifier, unique within the proxy deployment.
    pub id: String,
    /// Principal category inferred by the authentication plugin.
    pub kind: PrincipalKind,
}

/// Principal categories supported by first-party and custom auth plugins.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKind {
    /// Principal authenticated by an Anthropic-compatible API key.
    ApiKey,
    /// Principal authenticated as an OAuth subject.
    OAuthSubject,
    /// Principal authenticated by an internal key managed by cc-lb.
    InternalKey,
}

/// Compact principal category stored with managed API keys and lifecycle events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PrincipalKindLite {
    /// Human-operated principal.
    Human,
    /// Machine-operated principal.
    #[default]
    Machine,
}

/// Stable identity of one running cc-lb replica.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicaIdentity {
    /// Replica UUID persisted across process restarts.
    pub id: Uuid,
}

const RESERVED_PROXY_HEADERS: &[&str] = &[
    "accept",
    "api-key",
    "authorization",
    "connection",
    "content-length",
    "content-type",
    "cookie",
    "host",
    "keep-alive",
    "origin",
    "proxy-authorization",
    "proxy-connection",
    "referer",
    "set-cookie",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "user-agent",
    "x-api-key",
    "x-goog-api-key",
];

/// Validates and lowercases an optional proxy-injected identity header name.
pub fn normalize_and_validate_proxy_header(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("proxy_header cannot be empty");
    }
    if trimmed.len() > 128 {
        return Err("proxy_header cannot exceed 128 characters");
    }
    let normalized = trimmed.to_ascii_lowercase();
    let bytes = normalized.as_bytes();
    if !bytes[0].is_ascii_alphanumeric()
        || !bytes[bytes.len() - 1].is_ascii_alphanumeric()
        || !bytes
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
        || !bytes.iter().any(|b| b.is_ascii_alphabetic())
    {
        return Err(
            "proxy_header must be an HTTP header name using ASCII letters, digits, or '-'",
        );
    }
    if RESERVED_PROXY_HEADERS.contains(&normalized.as_str()) {
        return Err("proxy_header cannot use a reserved auth or protocol header");
    }
    Ok(Some(normalized))
}
