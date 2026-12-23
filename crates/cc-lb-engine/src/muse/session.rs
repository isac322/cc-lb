//! Muse Code session identity.

use http::HeaderMap;

use crate::lifecycle::identity::header_identity;

/// Stays the same for a main agent and its children, unlike
/// `x-tbh-session-id` and `x-meta-ai-gateway-session-id`.
pub(crate) const ROOT_SESSION_HEADER: &str = "x-tbh-root-session-id";

pub(crate) fn root_session(headers: &HeaderMap) -> Option<(String, &'static str)> {
    header_identity(headers, ROOT_SESSION_HEADER).map(|id| (id, ROOT_SESSION_HEADER))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    #[test]
    fn child_agents_share_the_root_session() {
        let mut headers = HeaderMap::new();
        headers.insert("x-tbh-session-id", HeaderValue::from_static("child"));
        assert_eq!(root_session(&headers), None);
        headers.insert(ROOT_SESSION_HEADER, HeaderValue::from_static("root"));
        assert_eq!(
            root_session(&headers),
            Some(("root".to_owned(), ROOT_SESSION_HEADER))
        );
    }
}
