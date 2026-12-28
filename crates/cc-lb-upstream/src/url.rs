use std::borrow::Cow;

use url::Url;

/// Query parameters that carry a client credential.
const CREDENTIAL_PARAMS: [&str; 4] = ["key", "api_key", "access_token", "auth_token"];

fn is_credential_param(name: &str) -> bool {
    CREDENTIAL_PARAMS
        .iter()
        .any(|param| name.eq_ignore_ascii_case(param))
}

fn is_query_api_key_param(segment: &str) -> bool {
    let raw_name = segment.split('=').next().unwrap_or(segment);
    if !raw_name.contains('%') {
        return is_credential_param(raw_name);
    }
    url::form_urlencoded::parse(raw_name.as_bytes())
        .next()
        .is_some_and(|(name, _)| is_credential_param(&name))
}

/// Removes case-insensitive credential query parameters (`key`, `api_key`,
/// `access_token` and `auth_token`, including percent-encoded names and
/// repeated parameters) while preserving all other query segments
/// and their order verbatim.
#[must_use]
pub fn scrub_query_api_key(query: &str) -> Cow<'_, str> {
    if !query.split('&').any(is_query_api_key_param) {
        return Cow::Borrowed(query);
    }

    Cow::Owned(
        query
            .split('&')
            .filter(|segment| !is_query_api_key_param(segment))
            .collect::<Vec<_>>()
            .join("&"),
    )
}

/// Removes the credential query parameters that [`scrub_query_api_key`]
/// removes from a URL while preserving non-secret
/// segments verbatim.
pub fn scrub_url_query_api_key(url: &mut Url) {
    let Some(query) = url.query() else {
        return;
    };
    let scrubbed = scrub_query_api_key(query);
    let (remove, replacement) = match scrubbed {
        Cow::Borrowed(clean) => (clean.is_empty(), None),
        Cow::Owned(clean) => {
            if clean.is_empty() {
                (true, None)
            } else {
                (false, Some(clean))
            }
        }
    };
    if remove {
        url.set_query(None);
    } else if let Some(clean) = replacement {
        url.set_query(Some(&clean));
    }
}

/// Builds the URL a request for `path` is sent to on an upstream at
/// `base_url`.
///
/// Only the scheme, host and port of `base_url` are kept: `path` replaces
/// any path on `base_url`, trailing slash or not, and `query` replaces its
/// query. The proxy and the API-key preflight both use this, so preflight
/// checks exactly the endpoint live traffic reaches.
#[must_use]
pub fn upstream_request_url(base_url: &Url, path: &str, query: Option<&str>) -> Url {
    let mut url = base_url.clone();
    url.set_path(path.trim_start_matches('/'));
    url.set_query(query);
    url
}

#[cfg(test)]
mod tests {
    use super::{scrub_query_api_key, scrub_url_query_api_key, upstream_request_url};
    use std::borrow::Cow;
    use url::Url;

    #[test]
    fn scrub_query_api_key_removes_key_segments() {
        assert_eq!(scrub_query_api_key("key=secret"), "");
        assert_eq!(scrub_query_api_key("KEY=secret"), "");
        assert_eq!(scrub_query_api_key("api_key=secret"), "");
        assert_eq!(scrub_query_api_key("API_KEY=secret"), "");
        assert_eq!(scrub_query_api_key("foo=1&key=secret&bar=2"), "foo=1&bar=2");
        assert_eq!(
            scrub_query_api_key("foo=1&api_key=secret&bar=2"),
            "foo=1&bar=2"
        );
        assert_eq!(
            scrub_query_api_key("foo=1&key=s1&api_key=s2&bar=2"),
            "foo=1&bar=2"
        );
        assert_eq!(scrub_query_api_key("key"), "");
        assert_eq!(scrub_query_api_key("api_key"), "");
        assert_eq!(scrub_query_api_key("%61pi_key=secret"), "");
        assert_eq!(scrub_query_api_key("%6bey=secret"), "");
        assert_eq!(
            scrub_query_api_key("foo=a%20b&%61pi_key=s1&%6bey=s2&%66oo=bar&API%5FKEY=s3&%4B%45%59"),
            "foo=a%20b&%66oo=bar"
        );
        assert!(matches!(scrub_query_api_key("foo=1"), Cow::Borrowed(_)));
        assert!(matches!(
            scrub_query_api_key("foo=a%20b&%66oo=bar"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn scrub_query_api_key_removes_token_segments() {
        for name in [
            "access_token",
            "ACCESS_TOKEN",
            "%61ccess_token",
            "access%5Ftoken",
            "auth_token",
            "Auth_Token",
            "auth%5ftoken",
        ] {
            assert_eq!(
                scrub_query_api_key(&format!("a=1&{name}=s1&b=%20&{name}=s2&{name}")),
                "a=1&b=%20",
                "{name}"
            );
        }
        for kept in [
            "access_tokens=1",
            "my_auth_token=1",
            "token=1",
            "%2561ccess_token=1",
        ] {
            assert!(
                matches!(scrub_query_api_key(kept), Cow::Borrowed(_)),
                "{kept}"
            );
        }
    }

    #[test]
    fn scrub_url_query_api_key_preserves_non_key_segments() {
        let mut url = Url::parse("https://example.com/path?key=secret&keep=1").expect("url");
        scrub_url_query_api_key(&mut url);
        assert_eq!(url.as_str(), "https://example.com/path?keep=1");

        let mut url_with_api_key =
            Url::parse("https://example.com/path?api_key=secret&keep=1").expect("url");
        scrub_url_query_api_key(&mut url_with_api_key);
        assert_eq!(url_with_api_key.as_str(), "https://example.com/path?keep=1");

        let mut only_key = Url::parse("https://example.com/path?KEY=secret").expect("url");
        scrub_url_query_api_key(&mut only_key);
        assert_eq!(only_key.as_str(), "https://example.com/path");

        let mut only_api_key = Url::parse("https://example.com/path?API_KEY=secret").expect("url");
        scrub_url_query_api_key(&mut only_api_key);
        assert_eq!(only_api_key.as_str(), "https://example.com/path");

        let mut encoded_api_key =
            Url::parse("https://example.com/path?%61pi_key=secret&keep=a%20b").expect("url");
        scrub_url_query_api_key(&mut encoded_api_key);
        assert_eq!(
            encoded_api_key.as_str(),
            "https://example.com/path?keep=a%20b"
        );

        let mut encoded_only_key =
            Url::parse("https://example.com/path?%6bey=secret").expect("url");
        scrub_url_query_api_key(&mut encoded_only_key);
        assert_eq!(encoded_only_key.as_str(), "https://example.com/path");
    }

    fn built(base: &str, path: &str, query: Option<&str>) -> String {
        let base = Url::parse(base).expect("test base URL parses");
        upstream_request_url(&base, path, query).to_string()
    }

    #[test]
    fn origin_only_base_gets_the_request_path() {
        assert_eq!(
            built("https://api.anthropic.com", "/v1/models", None),
            "https://api.anthropic.com/v1/models"
        );
        assert_eq!(
            built("https://api.anthropic.com/", "/v1/models", None),
            "https://api.anthropic.com/v1/models"
        );
    }

    #[test]
    fn base_path_prefix_is_replaced_with_or_without_trailing_slash() {
        for base in [
            "https://proxy.example.com/prefix",
            "https://proxy.example.com/prefix/",
            "https://proxy.example.com/v1/",
        ] {
            assert_eq!(
                built(base, "/v1/messages/count_tokens", None),
                "https://proxy.example.com/v1/messages/count_tokens",
                "{base}"
            );
        }
    }

    #[test]
    fn port_is_kept_and_query_is_replaced() {
        assert_eq!(
            built(
                "http://127.0.0.1:9000/x?stale=1",
                "v1/messages",
                Some("beta=true")
            ),
            "http://127.0.0.1:9000/v1/messages?beta=true"
        );
        assert_eq!(
            built("http://127.0.0.1:9000/?stale=1", "/v1/models", None),
            "http://127.0.0.1:9000/v1/models"
        );
    }
}
