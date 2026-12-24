//! Provider routes serve unambiguous request paths and reject the rest. Every
//! case records what a fake provider receives.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::response::{IntoResponse, Response};
use cc_lb_aead::{AeadService, EncryptedOAuthTokens, MuseMintedKey, OAuthTokenBundle};
use cc_lb_storage_api::upstream::UpstreamKind;
use cc_lb_storage_api::{OAuthTokensCreate, UpstreamCreate, UpstreamStore};
use reqwest::Method;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::common::{self, FixtureCredential, InProcessServer};

/// Marks proxied test requests, so catalog polls by the server's own scheduler
/// are not mistaken for them.
const PROBE_HEADER: &str = "x-path-probe";

/// Ambiguous IDs.
const AMBIGUOUS_IDS: &[&str] = &[
    "..",
    ".",
    "%2e%2e",
    "%2E%2E",
    "%2e.",
    ".%2E",
    "%2e",
    r"..\files",
    r"%2e%2e\files",
    r"%2E.\files",
    r".%2e\files",
    r"x\..\..\files",
    r"x\..\y",
    r"x\y",
    r"\x",
    r"x\",
    "..%2Ffiles",
    "..%2ffiles",
    "%2e%2e%2Ffiles",
    "%2e%2e%5cfiles",
    "..%5Cfiles",
    "x%2F..%2F..%2Ffiles",
    "x%5C%2E%2e%5Cy",
    "x%2F.%2Fy",
    "x%2F..",
    "%252e%252e",
    "..%252Ffiles",
    "%252E%252e%255Cfiles",
    "%25%32%65.%2Ffiles",
];

/// Ambiguous models for `{model}:{action}`.
const AMBIGUOUS_MODELS: &[&str] = &[
    "allowed/../denied",
    "allowed/%2e%2e/denied",
    "allowed/%2E%2e/denied",
    "allowed/.%2E/denied",
    "allowed/%2e./denied",
    "allowed/./denied",
    "allowed/%2E/denied",
    r"allowed\..\denied",
    r"allowed\%2E%2e\denied",
    r"allowed\denied",
    r"..\models\denied",
    "../../v1/models/denied",
    "allowed%2F..%2Fdenied",
    "allowed%2f%2e%2E%2fdenied",
    "allowed%5C..%5Cdenied",
    "allowed%2F.%2Fdenied",
    "allowed%252F%252e%252e%252Fdenied",
    "..%2Fmodels%2Fdenied",
];

type Calls = Arc<Mutex<Vec<String>>>;

/// Received request lines, and the `model` field of received JSON bodies.
#[derive(Clone, Default)]
struct Received {
    calls: Calls,
    models: Arc<Mutex<Vec<Value>>>,
}

struct FakeProvider {
    base_url: String,
    received: Received,
    task: JoinHandle<Result<(), std::io::Error>>,
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeProvider {
    async fn spawn(base_path: &str) -> Self {
        let received = Received::default();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind fake");
        let addr = listener.local_addr().expect("fake address");
        let router = Router::new()
            .fallback(record_call)
            .with_state(received.clone());
        Self {
            base_url: format!("http://{addr}{base_path}"),
            received,
            task: tokio::spawn(async move { axum::serve(listener, router).await }),
        }
    }

    fn take_calls(&self) -> Vec<String> {
        std::mem::take(&mut *self.received.calls.lock().expect("calls lock"))
    }
}

async fn record_call(State(received): State<Received>, request: Request) -> Response {
    if request.headers().contains_key(PROBE_HEADER) {
        received.calls.lock().expect("calls lock").push(format!(
            "{} {}",
            request.method(),
            request.uri().path()
        ));
        let body = to_bytes(request.into_body(), 1 << 20)
            .await
            .expect("request body");
        if let Ok(body) = serde_json::from_slice::<Value>(&body) {
            let model = body["model"].clone();
            received.models.lock().expect("models lock").push(model);
        }
    }
    axum::Json(json!({})).into_response()
}

fn oauth_tokens() -> Value {
    json!({
        "access_token": "path-integrity-access",
        "refresh_token": "",
        "expires_at_unix_secs": 1_900_000_000u64,
        "refresh_token_expires_at_unix_secs": null,
        "account_id": "path-integrity-account",
        "project_id": "path-integrity-project",
        "scopes": ["openid"],
        "never_refresh": true,
    })
}

/// Stores a subscription login that the admin API cannot import. The next admin
/// write publishes it.
async fn store_oauth_upstream(
    server: &InProcessServer,
    fake: &FakeProvider,
    name: &str,
    kind: UpstreamKind,
    bundle: &OAuthTokenBundle,
) {
    let id = Uuid::new_v4();
    let aead = AeadService::from_master_key([0; 32]);
    let tokens = EncryptedOAuthTokens::encrypt(&aead, bundle, id.as_bytes()).expect("seal tokens");
    UpstreamStore::create(
        server.storage.as_ref(),
        UpstreamCreate {
            id,
            name: name.to_owned(),
            kind,
            base_url: Some(fake.base_url.parse().expect("fake URL")),
            api_key_ciphertext: None,
            oauth_tokens: Some(OAuthTokensCreate {
                tokens,
                never_refresh: true,
            }),
            warmup_enabled: false,
            warmup_dialect_plugin: None,
            workspace_id: None,
            vertex: None,
            vertex_credential_type: None,
            vertex_quota_project_id: None,
            api_key_access: None,
        },
    )
    .await
    .expect("store OAuth upstream");
}

async fn setup(kinds: &[&str]) -> (InProcessServer, FakeProvider) {
    setup_at(kinds, "/").await
}

/// A server whose only enabled upstreams are `kinds`, all at `base_path` of one
/// fake provider.
async fn setup_at(kinds: &[&str], base_path: &str) -> (InProcessServer, FakeProvider) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let server = common::spawn_inprocess_server().await;
    let fake = FakeProvider::spawn(base_path).await;
    let client = reqwest::Client::new();
    let (_, seeded, _) = admin(&client, &server, Method::GET, "upstreams", None, None).await;
    for upstream in seeded["upstreams"].as_array().expect("upstreams") {
        let path = format!("upstreams/{}", upstream["id"].as_str().expect("id"));
        let (_, _, etag) = admin(&client, &server, Method::GET, &path, None, None).await;
        let body = Some(json!({ "enabled": false }));
        let (status, body, _) = admin(&client, &server, Method::PATCH, &path, body, etag).await;
        assert_eq!(status, 200, "disable seeded upstream: {body}");
    }
    for kind in kinds {
        if *kind == "anthropic_oauth" {
            let bundle = serde_json::from_value(oauth_tokens()).expect("token bundle");
            store_oauth_upstream(&server, &fake, kind, UpstreamKind::AnthropicOauth, &bundle).await;
            continue;
        }
        if *kind == "muse_oauth" {
            let bundle = OAuthTokenBundle::for_muse(
                "path-integrity-access".to_owned(),
                None,
                None,
                MuseMintedKey {
                    api_key: "LLM_1_path_integrity".to_owned(),
                    minted_at_unix_secs: 1,
                    api_origin: "https://api.meta.ai/".to_owned(),
                },
            );
            store_oauth_upstream(&server, &fake, kind, UpstreamKind::MuseOauth, &bundle).await;
            continue;
        }
        let mut spec = json!({ "name": kind, "kind": kind, "base_url": fake.base_url });
        if *kind == "vertex_api_key" {
            spec["express"] = json!(true);
        }
        let credential = if kind.ends_with("_oauth") {
            let mut tokens = oauth_tokens();
            if *kind != "gemini_oauth" {
                tokens["project_id"] = Value::Null;
            }
            FixtureCredential::OAuth(tokens)
        } else {
            FixtureCredential::ApiKey(match *kind {
                "anthropic_api_key" => "sk-ant-api03-path-integrity",
                "openai_api_key" => "sk-path-integrity",
                "xai_api_key" => "xai-path-integrity",
                "muse_api_key" => "LLM|path|integrity",
                _ => "AIza-path-integrity",
            })
        };
        common::create_upstream_with_credential(
            &client,
            server.admin_addr,
            server.admin_token,
            spec,
            credential,
        )
        .await;
    }
    (server, fake)
}

async fn admin(
    client: &reqwest::Client,
    server: &InProcessServer,
    method: Method,
    path: &str,
    body: Option<Value>,
    etag: Option<String>,
) -> (u16, Value, Option<String>) {
    let mut request = client
        .request(
            method,
            format!("http://{}/admin/v1/{path}", server.admin_addr),
        )
        .bearer_auth(server.admin_token);
    if let Some(etag) = etag {
        request = request.header("if-match", etag);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.expect("admin request");
    let etag = response
        .headers()
        .get("etag")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let status = response.status().as_u16();
    (status, response.json().await.expect("admin JSON"), etag)
}

/// Sends `path` byte for byte; an HTTP client library would normalize it.
async fn send(
    server: &InProcessServer,
    method: &str,
    path: &str,
    key: Option<&str>,
    upgrade: bool,
) -> (u16, String) {
    let body = if method == "POST" {
        r#"{"model":"allowed","contents":[{"role":"user","parts":[{"text":"hi"}]}]}"#
    } else {
        ""
    };
    send_body(server, method, path, key, upgrade, body).await
}

async fn send_body(
    server: &InProcessServer,
    method: &str,
    path: &str,
    key: Option<&str>,
    upgrade: bool,
    body: &str,
) -> (u16, String) {
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\n{PROBE_HEADER}: 1\r\n",
        server.proxy_addr
    );
    if let Some(key) = key {
        request.push_str(&format!("x-api-key: {key}\r\n"));
    }
    if upgrade {
        request.push_str(
            "Connection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n",
        );
    } else {
        request.push_str(&format!(
            "Connection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ));
    }
    let mut stream = TcpStream::connect(server.proxy_addr)
        .await
        .expect("connect proxy");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("send request");
    let mut received = Vec::new();
    // An upgrade response leaves the connection open, so stop at its body.
    let read = async {
        let mut chunk = [0; 4096];
        loop {
            let count = stream.read(&mut chunk).await.expect("read response");
            received.extend_from_slice(&chunk[..count]);
            let text = String::from_utf8_lossy(&received);
            let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                head.to_ascii_lowercase()
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .and_then(|length| length.parse::<usize>().ok())
                    .map_or(upgrade, |length| body.len() >= length)
            });
            if count == 0 || complete {
                break;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), read)
        .await
        .unwrap_or_else(|_| panic!("{method} {path}: no complete response"));
    let text = String::from_utf8_lossy(&received);
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or_default();
    let body = text
        .split_once("\r\n\r\n")
        .map_or_else(String::new, |(_, body)| body.to_owned());
    (status, body)
}

/// Whether `body` is a not-supported error in the shape the scope's clients parse.
fn is_provider_not_found(scope: &str, body: &str) -> bool {
    let Ok(body) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    match scope {
        "anthropic" => {
            body["type"] == "error" && body["error"]["type"] == "operation_not_supported"
        }
        "gemini" => body["error"]["code"] == 404 && body["error"]["status"].is_string(),
        "xai" => {
            body["code"] == "operation_not_supported"
                || body["error"]["code"] == "operation_not_supported"
        }
        _ => body["error"]["code"] == "operation_not_supported",
    }
}

/// Sends every case and checks that each gets the provider's 404 and that the
/// fake provider sees none of them.
async fn assert_rejected(
    server: &InProcessServer,
    fake: &FakeProvider,
    cases: &[(&str, &str, String)],
    upgrade: bool,
) {
    let key = Some(server.managed_key.plaintext.as_str());
    fake.take_calls();
    let mut failures = Vec::new();
    for (scope, method, path) in cases {
        let (status, body) = send(server, method, path, key, upgrade).await;
        let calls = fake.take_calls();
        if status != 404 || !is_provider_not_found(scope, &body) || !calls.is_empty() {
            failures.push(format!(
                "{method} {path} -> {status}, upstream received {calls:?}, body {body}"
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

async fn assert_forwarded(
    server: &InProcessServer,
    fake: &FakeProvider,
    cases: &[(&str, &str, &str)],
) {
    let key = Some(server.managed_key.plaintext.as_str());
    fake.take_calls();
    let mut failures = Vec::new();
    for (method, path, expected) in cases {
        let (status, body) = send(server, method, path, key, false).await;
        let calls = fake.take_calls();
        if !calls.iter().any(|call| call == expected) {
            failures.push(format!(
                "{method} {path} -> {status}, wanted {expected}, upstream received {calls:?}, body {body}"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn resource_cases() -> Vec<(&'static str, &'static str, String)> {
    let collections = [
        ("anthropic", "GET", "/anthropic/v1/models/", ""),
        ("openai", "GET", "/openai/v1/models/", ""),
        ("openai", "GET", "/openai/v1/responses/", ""),
        ("openai", "POST", "/openai/v1/responses/", "/cancel"),
        ("openai", "GET", "/openai/v1/files/", ""),
        ("openai", "GET", "/openai/v1/files/", "/content"),
        ("openai", "DELETE", "/openai/v1/vector_stores/", ""),
        ("openai", "POST", "/openai/v1/realtime/calls/", "/hangup"),
        (
            "openai",
            "POST",
            "/openai/backend-api/codex/realtime/calls/",
            "/hangup",
        ),
        ("xai", "GET", "/xai/v1/models/", ""),
        ("xai", "GET", "/xai/v1/image-generation-models/", ""),
        ("xai", "GET", "/xai/v1/videos/", ""),
        ("muse", "GET", "/muse/v1/models/", ""),
        ("muse", "GET", "/muse/v1/responses/", ""),
        ("muse", "GET", "/muse/v1/files/", "/content"),
        ("muse", "GET", "/muse/v1/videos/", ""),
        ("muse", "GET", "/muse/v1/containers/", "/files"),
        ("muse", "GET", "/muse/v1/3d/", ""),
    ];
    let mut cases = Vec::new();
    for (scope, method, prefix, suffix) in collections {
        for id in AMBIGUOUS_IDS {
            cases.push((scope, method, format!("{prefix}{id}{suffix}")));
        }
    }
    cases
}

fn gemini_cases() -> Vec<(&'static str, &'static str, String)> {
    let mut cases = Vec::new();
    for prefix in [
        "/gemini/v1beta/models/",
        "/gemini/v1/models/",
        "/gemini/v1beta/openai/models/",
    ] {
        for id in AMBIGUOUS_IDS {
            cases.push(("gemini", "GET", format!("{prefix}{id}")));
        }
    }
    // The unprefixed routes serve the generation actions too.
    for prefix in [
        "/gemini/v1beta/models/",
        "/gemini/v1/models/",
        "/v1beta/models/",
        "/v1/models/",
    ] {
        for action in ["generateContent", "streamGenerateContent", "countTokens"] {
            for model in AMBIGUOUS_MODELS {
                cases.push(("gemini", "POST", format!("{prefix}{model}:{action}")));
            }
        }
    }
    for action in ["embedContent", "batchEmbedContents", "predict"] {
        for model in AMBIGUOUS_MODELS {
            cases.push((
                "gemini",
                "POST",
                format!("/gemini/v1beta/models/{model}:{action}"),
            ));
        }
    }
    cases
}

const BASE_PATH: &str = "/gateway/team";
const API_KEY_KINDS: &[&str] = &[
    "anthropic_api_key",
    "openai_api_key",
    "gemini_api_key",
    "xai_api_key",
    "muse_api_key",
];
/// The two stored kinds come first, so that an admin write follows them.
const OAUTH_KINDS: &[&str] = &[
    "anthropic_oauth",
    "muse_oauth",
    "openai_oauth",
    "gemini_oauth",
    "xai_oauth",
];

#[tokio::test]
async fn api_key_routes_reject_ambiguous_paths() {
    let mut cases = resource_cases();
    cases.extend(gemini_cases());
    for base_path in ["/", BASE_PATH] {
        let (server, fake) = setup_at(API_KEY_KINDS, base_path).await;
        assert_rejected(&server, &fake, &cases, false).await;
    }
}

#[tokio::test]
async fn oauth_routes_reject_ambiguous_paths() {
    let mut cases = resource_cases();
    cases.extend(gemini_cases());
    for id in AMBIGUOUS_IDS {
        cases.push((
            "openai",
            "GET",
            format!("/openai/v1/models/{id}?client_version=1"),
        ));
    }
    for base_path in ["/", BASE_PATH] {
        let (server, fake) = setup_at(OAUTH_KINDS, base_path).await;
        assert_rejected(&server, &fake, &cases, false).await;
    }
}

#[tokio::test]
async fn vertex_routes_reject_ambiguous_paths() {
    for base_path in ["/", BASE_PATH] {
        let (server, fake) = setup_at(&["vertex_api_key"], base_path).await;
        assert_rejected(&server, &fake, &gemini_cases(), false).await;
    }
}

#[tokio::test]
async fn websocket_routes_reject_ambiguous_paths() {
    let (server, fake) = setup(API_KEY_KINDS).await;
    let mut cases = Vec::new();
    for prefix in ["/openai/v1/live/", "/openai/backend-api/codex/live/"] {
        for id in AMBIGUOUS_IDS {
            cases.push(("openai", "GET", format!("{prefix}{id}")));
        }
    }
    for id in AMBIGUOUS_IDS {
        cases.push((
            "gemini",
            "GET",
            format!(
                "/gemini/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent/{id}"
            ),
        ));
    }
    assert_rejected(&server, &fake, &cases, true).await;
}

#[tokio::test]
async fn ambiguous_models_are_rejected_with_an_allowlist() {
    let (server, fake) = setup(&["gemini_api_key"]).await;
    let client = reqwest::Client::new();
    let (_, principals, _) = admin(&client, &server, Method::GET, "principals", None, None).await;
    let [principal] = principals["principals"]
        .as_array()
        .expect("principals")
        .as_slice()
    else {
        panic!("expected only the fixture principal: {principals}");
    };
    let path = format!(
        "principals/{}/allowed_models",
        principal["id"].as_str().expect("principal id")
    );
    let (_, current, _) = admin(&client, &server, Method::GET, &path, None, None).await;
    let body = json!({
        "models": ["allowed", "allowed/*", "allowed\\*"],
        "expected_revision": current["revision"],
    });
    let (status, body, _) = admin(&client, &server, Method::PUT, &path, Some(body), None).await;
    assert_eq!(status, 200, "set allowlist: {body}");

    let key = Some(server.managed_key.plaintext.as_str());
    let (status, body) = send(
        &server,
        "POST",
        "/gemini/v1beta/models/denied:generateContent",
        key,
        false,
    )
    .await;
    assert!((400..500).contains(&status), "{status} {body}");
    assert_eq!(fake.take_calls(), Vec::<String>::new());

    let cases = AMBIGUOUS_MODELS
        .iter()
        .map(|model| {
            (
                "gemini",
                "POST",
                format!("/gemini/v1beta/models/{model}:generateContent"),
            )
        })
        .collect::<Vec<_>>();
    assert_rejected(&server, &fake, &cases, false).await;
    assert_forwarded(
        &server,
        &fake,
        &[(
            "POST",
            "/gemini/v1beta/models/allowed:generateContent",
            "POST /v1beta/models/allowed:generateContent",
        )],
    )
    .await;
}

#[tokio::test]
async fn ambiguous_paths_require_authentication() {
    let (server, fake) = setup(&["gemini_api_key"]).await;
    for (method, path, upgrade) in [
        ("GET", r"/gemini/v1beta/models/..\files", false),
        ("GET", r"/openai/v1/models/..\files", false),
        (
            "POST",
            "/v1beta/models/allowed/../denied:generateContent",
            false,
        ),
        ("GET", "/openai/v1/live/..", true),
    ] {
        let (status, body) = send(&server, method, path, None, upgrade).await;
        assert_eq!(status, 401, "{method} {path}: {body}");
    }
    assert_eq!(fake.take_calls(), Vec::<String>::new());
}

#[tokio::test]
async fn an_unrouted_method_is_rejected() {
    let (server, fake) = setup(&["openai_api_key"]).await;
    let key = Some(server.managed_key.plaintext.as_str());
    let (status, body) = send(&server, "POST", "/openai/v1/models/gpt-4.1", key, false).await;
    assert_eq!(status, 405, "{body}");
    assert_eq!(fake.take_calls(), Vec::<String>::new());
}

#[tokio::test]
async fn ordinary_paths_reach_api_key_upstreams_unchanged() {
    let (server, fake) = setup(API_KEY_KINDS).await;
    let paths = [
        ("GET", "/anthropic", "/v1/models"),
        ("GET", "/anthropic", "/v1/models/claude-sonnet-4-5"),
        ("GET", "/anthropic", "/v1/models/claude..x"),
        ("GET", "/openai", "/v1/models/gpt-4.1"),
        ("GET", "/openai", "/v1/models/ft:gpt-4.1:org::id"),
        ("GET", "/openai", "/v1/models/org%2Fmodel"),
        ("GET", "/openai", "/v1/models/org%252Fmodel"),
        ("GET", "/openai", "/v1/models/org%2F...%5Cv1..2"),
        ("GET", "/openai", "/v1/models/..."),
        ("GET", "/openai", "/v1/files/file-1/content"),
        ("GET", "/xai", "/v1/models/grok-4.20"),
        ("GET", "/muse", "/v1/models/muse-spark-1.3"),
        ("GET", "/gemini", "/v1beta/models/gemini-2.5-flash"),
        ("GET", "/gemini", "/v1beta/openai/models/gemini-2.5-flash"),
        (
            "POST",
            "/gemini",
            "/v1/models/gemini-2.5-flash:generateContent",
        ),
        ("POST", "", "/v1beta/models/gemini-2.5-flash:countTokens"),
        (
            "POST",
            "/gemini",
            "/v1beta/models/team/group/model.v1:generateContent",
        ),
        ("POST", "", "/v1beta/models/team/model:generateContent"),
        (
            "POST",
            "/gemini",
            "/v1beta/models/team%2Fmodel%20x:generateContent",
        ),
        (
            "POST",
            "/gemini",
            "/v1beta/models/text-embedding-004:embedContent",
        ),
    ];
    let owned = paths
        .iter()
        .map(|(method, prefix, path)| {
            (
                *method,
                format!("{prefix}{path}"),
                format!("{method} {path}"),
            )
        })
        .collect::<Vec<_>>();
    let mut cases = owned
        .iter()
        .map(|(method, path, expected)| (*method, path.as_str(), expected.as_str()))
        .collect::<Vec<_>>();
    // URL building may still encode a character without changing the path.
    cases.push(("GET", "/openai/v1/models/a\"b", "GET /v1/models/a%22b"));
    assert_forwarded(&server, &fake, &cases).await;
}

#[tokio::test]
async fn ordinary_paths_reach_vertex_and_oauth_upstreams() {
    let (server, fake) = setup(&["vertex_api_key"]).await;
    assert_forwarded(
        &server,
        &fake,
        &[(
            "POST",
            "/gemini/v1beta/models/gemini-2.5-flash:generateContent",
            "POST /v1beta1/publishers/google/models/gemini-2.5-flash:generateContent",
        )],
    )
    .await;
    let (server, fake) = setup(OAUTH_KINDS).await;
    assert_forwarded(
        &server,
        &fake,
        &[
            (
                "GET",
                "/anthropic/v1/models/claude-sonnet-4-5",
                "GET /v1/models/claude-sonnet-4-5",
            ),
            (
                "GET",
                "/xai/v1/models/grok-4.20",
                "GET /v1/models/grok-4.20",
            ),
            (
                "POST",
                "/gemini/v1beta/models/gemini-2.5-flash:generateContent",
                "POST /v1internal:generateContent",
            ),
        ],
    )
    .await;
}

/// API-key upstreams use only the origin of their base URL. Codex and Code
/// Assist upstreams keep its path.
#[tokio::test]
async fn ordinary_paths_reach_upstreams_with_a_base_path() {
    let (server, fake) = setup_at(API_KEY_KINDS, BASE_PATH).await;
    assert_forwarded(
        &server,
        &fake,
        &[
            (
                "GET",
                "/anthropic/v1/models/claude-sonnet-4-5",
                "GET /v1/models/claude-sonnet-4-5",
            ),
            (
                "GET",
                "/openai/v1/models/org%2Fmodel",
                "GET /v1/models/org%2Fmodel",
            ),
            (
                "GET",
                "/xai/v1/models/grok-4.20",
                "GET /v1/models/grok-4.20",
            ),
            (
                "GET",
                "/muse/v1/models/muse-spark-1.3",
                "GET /v1/models/muse-spark-1.3",
            ),
            (
                "POST",
                "/gemini/v1beta/models/team/group/model.v1:generateContent",
                "POST /v1beta/models/team/group/model.v1:generateContent",
            ),
        ],
    )
    .await;

    let (server, fake) = setup_at(&["vertex_api_key"], BASE_PATH).await;
    assert_forwarded(
        &server,
        &fake,
        &[(
            "POST",
            "/gemini/v1beta/models/gemini-2.5-flash:generateContent",
            "POST /v1beta1/publishers/google/models/gemini-2.5-flash:generateContent",
        )],
    )
    .await;

    let (server, fake) = setup_at(OAUTH_KINDS, BASE_PATH).await;
    assert_forwarded(
        &server,
        &fake,
        &[
            (
                "GET",
                "/anthropic/v1/models/claude-sonnet-4-5",
                "GET /v1/models/claude-sonnet-4-5",
            ),
            (
                "GET",
                "/xai/v1/models/grok-4.20",
                "GET /v1/models/grok-4.20",
            ),
            (
                "GET",
                "/openai/v1/models/gpt-5?client_version=1",
                "GET /gateway/team/models/gpt-5",
            ),
            (
                "GET",
                "/openai/backend-api/codex/models?client_version=1",
                "GET /gateway/team/models",
            ),
            (
                "POST",
                "/gemini/v1beta/models/gemini-2.5-flash:generateContent",
                "POST /gateway/team:generateContent",
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn a_code_assist_body_names_the_model_of_its_path() {
    let (server, fake) = setup(&["gemini_oauth"]).await;
    let key = Some(server.managed_key.plaintext.as_str());
    let request = json!({ "contents": [{ "role": "user", "parts": [{ "text": "hi" }] }] });
    let paths = [
        "/gemini/v1beta/models/gemini-2.5-flash:generateContent",
        "/gemini/v1/models/gemini-2.5-flash:streamGenerateContent",
        "/v1beta/models/gemini-2.5-flash:generateContent",
    ];
    for path in paths {
        for model in [
            json!("gemini-2.5-pro"),
            json!("models/gemini-2.5-pro"),
            json!(""),
            json!(7),
            Value::Null,
        ] {
            let body = json!({ "model": model, "request": request }).to_string();
            let (status, response) = send_body(&server, "POST", path, key, false, &body).await;
            assert_eq!(status, 400, "{path} {model}: {response}");
            let error: Value = serde_json::from_str(&response).expect("JSON error");
            assert_eq!(error["error"]["code"], 400, "{response}");
            assert_eq!(error["error"]["status"], "INVALID_ARGUMENT", "{response}");
            assert_eq!(fake.take_calls(), Vec::<String>::new(), "{path} {model}");
        }
        for (body, forwarded) in [
            (
                json!({ "model": "gemini-2.5-flash", "request": request }),
                "gemini-2.5-flash",
            ),
            (
                json!({ "model": "models/gemini-2.5-flash", "request": request }),
                "models/gemini-2.5-flash",
            ),
            (request.clone(), "gemini-2.5-flash"),
            // A native body is wrapped under the path's model.
            (
                json!({ "model": "gemini-2.5-pro", "contents": request["contents"] }),
                "gemini-2.5-flash",
            ),
        ] {
            fake.received.models.lock().expect("models lock").clear();
            let (status, response) =
                send_body(&server, "POST", path, key, false, &body.to_string()).await;
            assert_eq!(status, 200, "{path} {body}: {response}");
            assert_eq!(fake.take_calls().len(), 1, "{path} {body}");
            assert_eq!(
                *fake.received.models.lock().expect("models lock"),
                [json!(forwarded)],
                "{path} {body}"
            );
        }
    }
}

#[tokio::test]
async fn a_wrapped_body_with_native_fields_is_rejected() {
    let path = "/gemini/v1beta/models/gemini-2.5-flash:generateContent";
    let request = json!({ "contents": [{ "role": "user", "parts": [{ "text": "hi" }] }] });
    for kind in ["gemini_oauth", "gemini_api_key", "vertex_api_key"] {
        let (server, fake) = setup(&[kind]).await;
        let key = Some(server.managed_key.plaintext.as_str());
        for field in [
            "contents",
            "tools",
            "generationConfig",
            "generation_config",
            "systemInstruction",
            "system_instruction",
            "cachedContent",
            "cached_content",
        ] {
            let mut body = json!({ "model": "gemini-2.5-flash", "request": request });
            body[field] = json!({});
            let (status, response) =
                send_body(&server, "POST", path, key, false, &body.to_string()).await;
            assert_eq!(status, 400, "{kind} {field}: {response}");
            let error: Value = serde_json::from_str(&response).expect("JSON error");
            assert_eq!(error["error"]["status"], "INVALID_ARGUMENT", "{response}");
            assert_eq!(fake.take_calls(), Vec::<String>::new(), "{kind} {field}");
        }
    }
}
