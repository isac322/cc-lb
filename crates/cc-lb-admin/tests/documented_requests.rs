//! The install guides show JSON bodies that readers copy. This test sends every
//! documented upstream and principal create body to the admin API, so a change
//! to the request contract cannot leave a guide with a body the server refuses.

use std::path::Path;

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::admin_test_common;

const GUIDES: [&str; 3] = [
    "site/src/content/docs/getting-started/install.md",
    "docs/runtime-management.md",
    "docs/cc-lb-guide.html",
];

#[tokio::test]
async fn documented_create_bodies_are_accepted() {
    let server = admin_test_common::spawn_admin_server().await;
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut sent = 0;
    let mut refused = Vec::new();

    for guide in GUIDES {
        let source = std::fs::read_to_string(root.join(guide)).expect("guide is readable");
        let text = if guide.ends_with(".html") {
            html_text(&source)
        } else {
            source
        };
        let (mut upstreams, mut principals) = (0, 0);

        for (line, mut body) in create_bodies(&text) {
            let path = match body["kind"].as_str() {
                Some("human" | "machine") => {
                    principals += 1;
                    "/admin/v1/principals"
                }
                _ => {
                    upstreams += 1;
                    "/admin/v1/upstreams"
                }
            };
            sent += 1;
            body["name"] = json!(format!("documented-{sent}"));
            let (status, _, response) = server.client.post_json(path, body.clone()).await;
            if status != StatusCode::CREATED {
                refused.push(format!(
                    "{guide}:{line}: POST {path} {body} -> {status} {response}"
                ));
            }
        }

        assert!(upstreams > 0, "{guide} shows no upstream create body");
        assert!(principals > 0, "{guide} shows no principal create body");
    }

    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

/// Finds the JSON objects that start with a `name` field and have a `kind`,
/// with the line each starts on. Objects with `oauth_tokens` are input files for
/// the CLI, which splits them into several requests.
fn create_bodies(text: &str) -> Vec<(usize, Value)> {
    text.match_indices('{')
        .filter(|(start, _)| text[start + 1..].trim_start().starts_with("\"name\""))
        .filter_map(|(start, _)| {
            let body = serde_json::Deserializer::from_str(&text[start..])
                .into_iter::<Value>()
                .next()?
                .ok()?;
            let is_create = body.get("kind").is_some() && body.get("oauth_tokens").is_none();
            is_create.then(|| (text[..start].matches('\n').count() + 1, body))
        })
        .collect()
}

/// Drops tags and decodes the entities the guide uses. A `<` that no `>`
/// closes before the next `<` is text, as in the guide's shell and JavaScript.
fn html_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(open) = rest.find('<') {
        text.push_str(&rest[..open]);
        let tag = &rest[open + 1..];
        match tag.find(['<', '>']) {
            Some(end) if end > 0 && tag.as_bytes()[end] == b'>' => {
                // Keep line breaks inside a tag so reported lines stay right.
                text.extend(tag[..end].chars().filter(|c| *c == '\n'));
                rest = &tag[end + 1..];
            }
            _ => {
                text.push('<');
                rest = tag;
            }
        }
    }
    text.push_str(rest);
    text.replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}
