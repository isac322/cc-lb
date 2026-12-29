use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;

use cc_lb_aead::AeadService;
use cc_lb_storage_api::UpstreamStore;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt as _;
use uuid::Uuid;

use crate::common;

#[tokio::test]
async fn admin_separate_listener() {
    let server = common::spawn_test_server().await;
    let admin = common::http_get(server.admin_addr, "/admin/health")
        .await
        .expect("admin health");
    let proxy = common::proxy_get(
        server.proxy_addr,
        "/admin/health",
        &server.managed_key.plaintext,
    )
    .await
    .expect("proxy admin path");

    assert_eq!(admin.status, 200);
    assert!(admin.body.contains(r#""status":"ok""#));
    assert_ne!(proxy.status, 200);
}

#[tokio::test]
async fn server_and_admin_build_metadata_agree() {
    cc_lb_server::build_meta::init(
        option_env!("CC_LB_GIT_SHA"),
        option_env!("CC_LB_BUILD_TIME"),
    );
    let server = common::spawn_test_server().await;
    let proxy_health = common::http_get(server.proxy_addr, "/healthz")
        .await
        .expect("proxy health");
    let admin_health = common::http_get(server.admin_addr, "/admin/health")
        .await
        .expect("admin health");
    let admin_status = common::admin_get(server.admin_addr, "/admin/v1/status", "admin-token")
        .await
        .expect("admin status");

    assert_eq!(proxy_health.status, 200);
    assert_eq!(admin_health.status, 200);
    assert_eq!(admin_status.status, 200);

    let proxy_json: serde_json::Value =
        serde_json::from_str(&proxy_health.body).expect("proxy health JSON");
    let health_json: serde_json::Value =
        serde_json::from_str(&admin_health.body).expect("admin health JSON");
    let status_json: serde_json::Value =
        serde_json::from_str(&admin_status.body).expect("admin status JSON");
    assert_eq!(
        proxy_json["build"]["git_sha"], status_json["git_sha"],
        "git_sha differs between proxy health and admin status"
    );
    assert_eq!(health_json["status"], "ok");
    assert!(health_json["uptime_secs"].is_u64());
    let profile = proxy_json["build"]["profile"]
        .as_str()
        .expect("build profile");
    assert!(
        matches!(profile, "debug" | "release"),
        "unexpected Cargo build profile: {profile}"
    );
    let rustc = proxy_json["build"]["rustc"]
        .as_str()
        .expect("rustc provenance");
    assert!(
        rustc.starts_with("rustc "),
        "unexpected rustc provenance: {rustc}"
    );
    let target = proxy_json["build"]["target"]
        .as_str()
        .expect("target provenance");
    assert!(
        target.contains(std::env::consts::ARCH),
        "target does not match compiled architecture: {target}"
    );

    for (proxy_key, status_key) in [
        ("rustc", "rust_version"),
        ("profile", "profile"),
        ("target", "target"),
    ] {
        assert_eq!(
            proxy_json["build"][proxy_key], status_json["build"][status_key],
            "{proxy_key} differs between proxy health and admin status"
        );
    }
    assert_eq!(health_json["git_sha"], proxy_json["build"]["git_sha"]);
    assert_eq!(status_json["version"], proxy_json["build"]["version"]);
    assert_eq!(health_json["version"], proxy_json["build"]["version"]);

    let cli = Command::new(env!("CARGO_BIN_EXE_cc-lb"))
        .arg("--version")
        .output()
        .expect("CLI version");
    assert!(cli.status.success());
    assert_eq!(
        String::from_utf8(cli.stdout)
            .expect("UTF-8 CLI version")
            .trim(),
        format!(
            "cc-lb {} ({})",
            proxy_json["build"]["version"]
                .as_str()
                .expect("build version"),
            proxy_json["build"]["git_sha"].as_str().expect("build SHA"),
        )
    );

    for route in ["/admin/v1/status", "/admin/v1/upstreams"] {
        let response = common::http_get(server.admin_addr, route)
            .await
            .expect("unauthenticated admin request");
        assert_eq!(response.status, 401, "{route} must remain protected");
    }
}

async fn run_cli_import(
    admin_addr: std::net::SocketAddr,
    subcommand: &str,
    existing: Option<(&str, u64)>,
    input_file: Option<&Path>,
    body: Value,
) -> Output {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_cc-lb"));
    command
        .args([
            "admin",
            "--base-url",
            &format!("http://{admin_addr}"),
            "upstreams",
            subcommand,
        ])
        .env("CC_LB_ADMIN_TOKEN", "admin-token")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some((id, revision)) = existing {
        command.args(["--id", id, "--revision", &revision.to_string()]);
    }
    command.arg("--input");
    let bytes = serde_json::to_vec(&body).unwrap();
    if let Some(file) = input_file {
        tokio::fs::write(file, &bytes).await.unwrap();
        command.arg(file);
    } else {
        command.arg("-").stdin(Stdio::piped());
    }
    let mut child = command.spawn().unwrap();
    if input_file.is_none() {
        child.stdin.take().unwrap().write_all(&bytes).await.unwrap();
    }
    child.wait_with_output().await.unwrap()
}

async fn cli_import(
    server: &common::TestServer,
    subcommand: &str,
    existing: Option<(&str, u64)>,
    input_file: Option<&Path>,
    body: Value,
) -> Value {
    let output = run_cli_import(server.admin_addr, subcommand, existing, input_file, body).await;
    assert!(
        output.status.success(),
        "{}: {}",
        subcommand,
        String::from_utf8_lossy(&output.stderr),
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(!text.contains("cli-fixture-secret"));
    assert!(output.stderr.is_empty());
    serde_json::from_str(&text).unwrap()
}

#[tokio::test]
async fn admin_credential_cli_keeps_warmup_off_if_oauth_install_fails() {
    let server = common::spawn_test_server().await;
    let storage = cc_lb_storage_sqlite::open_sqlite_existing(
        &format!("sqlite://{}", server.sqlite_path.display()),
        Arc::new(cc_lb_clock::SystemClock),
    )
    .await
    .unwrap();
    for (label, warmup) in [
        ("default", None),
        ("enabled", Some(true)),
        ("disabled", Some(false)),
    ] {
        let name = format!("cli-incomplete-import-{label}");
        let mut body = json!({
            "name": name,
            "kind": "gemini_oauth",
            "oauth_tokens": {
                "access_token": "cli-fixture-secret-invalid",
                "expires_at_unix_secs": 1,
                "never_refresh": true,
            },
        });
        // The missing Gemini project fails installation, not shell creation.
        if let Some(warmup) = warmup {
            body["warmup_enabled"] = json!(warmup);
        }
        let output = run_cli_import(server.admin_addr, "credential", None, None, body).await;
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        let shell = storage.get_by_name(&name).await.unwrap().unwrap();
        assert!(stderr.contains(&shell.id.to_string()));
        assert!(stderr.contains("HTTP status 400"));
        assert!(!stderr.contains("cli-fixture-secret"));
        assert!(shell.oauth_credentials.is_none());
        assert!(
            !shell.warmup_enabled,
            "{label}: failed import left warmup enabled"
        );
    }
}

#[tokio::test]
async fn admin_credential_cli_imports_and_replaces_credentials() {
    let server = common::spawn_test_server().await;
    let storage = cc_lb_storage_sqlite::open_sqlite_existing(
        &format!("sqlite://{}", server.sqlite_path.display()),
        Arc::new(cc_lb_clock::SystemClock),
    )
    .await
    .unwrap();
    let imported = cli_import(
        &server,
        "credential",
        None,
        None,
        json!({
            "name": "cli-gemini-import",
            "kind": "gemini_oauth",
            "project_id": "cli-first-project",
            "oauth_tokens": {
                "access_token": "cli-fixture-secret-first",
                "never_refresh": true,
                "expires_at_unix_secs": 1,
            },
        }),
    )
    .await;
    let id = imported["id"].as_str().unwrap();
    let revision = imported["spec_revision"].as_u64().unwrap();
    let uuid: Uuid = id.parse().unwrap();
    let before = storage.get_by_id(uuid).await.unwrap().unwrap();
    assert!(before.oauth_credentials.is_some());
    assert!(before.warmup_enabled);
    assert_eq!(imported["warmup_enabled"], true);

    let replacement = cli_import(
        &server,
        "import",
        Some((id, revision)),
        Some(&server.config_path().with_file_name("credential.json")),
        json!({
            "name": "cli-gemini-replacement",
            "warmup_enabled": false,
            "oauth_token_bundle": {
                "access_token": "cli-fixture-secret-second",
                "never_refresh": true,
                "expires_at_unix_secs": 2,
                "project_id": "cli-next-project",
            },
        }),
    )
    .await;
    assert_eq!(replacement["id"], id);
    assert_eq!(replacement["name"], "cli-gemini-replacement");
    let after = storage.get_by_id(uuid).await.unwrap().unwrap();
    assert!(!after.warmup_enabled);
    assert_eq!(
        after.oauth_token_generation,
        before.oauth_token_generation + 1
    );
    let bundle = after
        .oauth_credentials
        .unwrap()
        .decrypt(&AeadService::from_master_key([0; 32]), uuid.as_bytes())
        .unwrap();
    assert_eq!(bundle.access_token, "cli-fixture-secret-second");
    assert_eq!(bundle.project_id.as_deref(), Some("cli-next-project"));

    let imported_xai = cli_import(
        &server,
        "credential",
        None,
        None,
        json!({
            "name": "cli-xai-import",
            "kind": "xai_oauth",
            "oauth_tokens": {
                "access_token": "cli-fixture-secret-xai",
                "expires_at_unix_secs": 1,
            },
        }),
    )
    .await;
    assert_eq!(imported_xai["warmup_enabled"], false);

    let imported_key = cli_import(
        &server,
        "credential",
        None,
        None,
        json!({
            "name": "cli-api-key-import",
            "kind": "anthropic_api_key",
            "api_key_value": "sk-ant-api03-cli-fixture-secret-1234567890",
            "base_url": "http://127.0.0.1:9",
            "skip_preflight": true,
        }),
    )
    .await;
    let key_id = imported_key["id"].as_str().unwrap().parse().unwrap();
    let record = storage.get_by_id(key_id).await.unwrap().unwrap();
    assert!(record.api_key_ciphertext.is_some());
    assert_eq!(
        record.base_url.as_ref().unwrap().as_str(),
        "http://127.0.0.1:9/"
    );

    let destination_only = cli_import(
        &server,
        "credential",
        None,
        None,
        json!({
            "name": "cli-prepare-destination",
            "kind": "openai_oauth",
            "base_url": "https://gateway.example.test/backend-api/codex",
        }),
    )
    .await;
    assert_eq!(
        destination_only["base_url"],
        "https://gateway.example.test/backend-api/codex"
    );
    let cleared = cli_import(
        &server,
        "credential",
        Some((
            destination_only["id"].as_str().unwrap(),
            destination_only["spec_revision"].as_u64().unwrap(),
        )),
        None,
        json!({"clear_base_url": true, "name": "cli-default-destination"}),
    )
    .await;
    assert!(cleared["base_url"].is_null());
    assert_eq!(cleared["name"], "cli-default-destination");

    let imported_google = cli_import(
        &server,
        "credential",
        None,
        None,
        json!({
            "name": "cli-vertex-import",
            "kind": "vertex_credential",
            "location": "global",
            "base_url": "http://127.0.0.1:9/ignored",
            "skip_preflight": true,
            "google_credential": json!({
                "type": "service_account",
                "project_id": "cli-vertex-project",
                "client_email": "cli-fixture-secret@cli-vertex-project.iam.gserviceaccount.com",
                "private_key": include_str!("fixtures/tls/key-a.pem"),
            }).to_string(),
        }),
    )
    .await;
    assert_eq!(imported_google["base_url"], "http://127.0.0.1:9/");
    let google_id = imported_google["id"].as_str().unwrap();
    let revision = imported_google["spec_revision"].as_u64().unwrap();
    assert_eq!(
        imported_google["vertex"]["project_id"],
        "cli-vertex-project"
    );
    assert_eq!(
        imported_google["vertex"]["credential_type"],
        "service_account"
    );
    let switched_google = cli_import(
        &server,
        "credential",
        Some((google_id, revision)),
        None,
        json!({
            "skip_preflight": true,
            "google_credential": json!({
                "type": "authorized_user",
                "client_id": "cli-vertex-client",
                "client_secret": "cli-fixture-secret-client",
                "refresh_token": "cli-fixture-secret-refresh",
                "quota_project_id": "cli-vertex-quota-project",
            }).to_string(),
        }),
    )
    .await;
    assert_eq!(switched_google["id"], google_id);
    assert_eq!(
        switched_google["vertex"]["credential_type"],
        "authorized_user"
    );
    assert_eq!(
        switched_google["vertex"]["quota_project_id"],
        "cli-vertex-quota-project"
    );
}

/// The server refuses a field it does not know. The CLI must not hide such a
/// field from it, and must show which one was refused.
#[tokio::test]
async fn admin_credential_cli_names_refused_fields_and_drops_none() {
    let server = common::spawn_test_server().await;
    let storage = cc_lb_storage_sqlite::open_sqlite_existing(
        &format!("sqlite://{}", server.sqlite_path.display()),
        Arc::new(cc_lb_clock::SystemClock),
    )
    .await
    .unwrap();
    const KEY: &str = "sk-proj-cli-fixture-secret-1234567890";
    let refused = async |existing: Option<(&str, u64)>, body: Value, words: &[&str]| {
        let request = body.to_string();
        let output = run_cli_import(server.admin_addr, "credential", existing, None, body).await;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{request}");
        assert!(output.stdout.is_empty(), "{request}");
        for word in words {
            assert!(stderr.contains(word), "{request}: {stderr}");
        }
        assert!(!stderr.contains("cli-fixture-secret"), "{stderr}");
        assert!(!stderr.contains("committed changes"), "{stderr}");
    };

    let new = |field: &str, value: Value| {
        let mut body = json!({ "name": "cli-refused", "kind": "openai_api_key" });
        body[field] = value;
        body
    };
    for (body, words) in [
        (
            new("enabled", json!(false)),
            ["HTTP status 422", "(field: enabled)"],
        ),
        (
            new("api_key", json!(KEY)),
            ["HTTP status 422", "(field: api_key)"],
        ),
        (
            new("api_key_value", json!([KEY])),
            ["api_key_value", "string"],
        ),
    ] {
        refused(None, body, &words).await;
    }
    assert!(storage.get_by_name("cli-refused").await.unwrap().is_none());

    let created = cli_import(
        &server,
        "credential",
        None,
        None,
        json!({
            "name": "cli-openai",
            "kind": "openai_api_key",
            "api_key_value": KEY,
            "base_url": "http://127.0.0.1:9",
            "skip_preflight": true,
        }),
    )
    .await;
    let id = created["id"].as_str().unwrap();
    let revision = created["spec_revision"].as_u64().unwrap();
    let stored = async || {
        storage
            .get_by_id(id.parse().unwrap())
            .await
            .unwrap()
            .unwrap()
    };
    let before = stored().await;
    for (field, value) in [
        ("enabld", json!(false)),
        ("workspace", json!(null)),
        // An existing upstream keeps its kind.
        ("kind", json!("openai_api_key")),
    ] {
        let mut body = json!({
            "api_key_value": "sk-proj-cli-fixture-secret-replacement",
            "skip_preflight": true,
        });
        body[field] = value;
        let named = format!("validation_failed (field: {field})");
        refused(Some((id, revision)), body, &["HTTP status 422", &named]).await;
        assert_eq!(stored().await, before, "{field}");
    }

    let updated = cli_import(
        &server,
        "credential",
        Some((id, revision)),
        None,
        json!({
            "api_key_value": "sk-proj-cli-fixture-secret-replacement",
            "openai_org_id": "org-cli0001",
            "skip_preflight": true,
        }),
    )
    .await;
    assert_eq!(updated["openai_org_id"], "org-cli0001");
    assert_ne!(stored().await.api_key_ciphertext, before.api_key_ciphertext);
}

/// The server's messages can quote a value of the wrong type, and a secret can
/// stand in any field.
#[tokio::test]
async fn admin_credential_cli_never_prints_a_misplaced_secret() {
    let server = common::spawn_test_server().await;
    const SECRET: &str = "cli-fixture-secret";
    let create = |kind: &str| json!({ "name": "cli-misplaced", "kind": kind });
    let with = |mut body: Value, fields: Value| {
        body.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        body
    };
    let google = json!({
        "type": "authorized_user",
        "client_id": "cli-client",
        "client_secret": SECRET,
        "refresh_token": SECRET,
    })
    .to_string();
    let mut ids = Vec::new();
    for (name, body) in [
        ("cli-key", json!({ "kind": "openai_api_key" })),
        ("cli-anthropic", json!({ "kind": "anthropic_api_key" })),
        ("cli-oauth", json!({ "kind": "openai_oauth" })),
        (
            "cli-google",
            json!({
                "kind": "vertex_credential",
                "vertex_credential_type": "authorized_user",
                "project_id": "project",
                "location": "global",
            }),
        ),
    ] {
        let created = cli_import(
            &server,
            "credential",
            None,
            None,
            with(body, json!({ "name": name })),
        )
        .await;
        ids.push((
            created["id"].as_str().unwrap().to_owned(),
            created["spec_revision"].as_u64().unwrap(),
        ));
    }
    let [key, anthropic, oauth, vertex] = &ids[..] else {
        unreachable!("four upstreams")
    };
    for (route, existing, body, words) in [
        (
            "create",
            None,
            with(
                create("anthropic_api_key"),
                json!({ "warmup_enabled": SECRET }),
            ),
            "HTTP status 422 Unprocessable Entity: validation_failed",
        ),
        (
            "create with a secret as kind",
            None,
            create(SECRET),
            "HTTP status 422 Unprocessable Entity: validation_failed",
        ),
        (
            "create with WIF",
            None,
            with(create("openai_api_key"), json!({ "wif_config": SECRET })),
            "HTTP status 422 Unprocessable Entity: validation_failed",
        ),
        (
            "update",
            Some(key),
            json!({ "enabled": SECRET }),
            "HTTP status 422 Unprocessable Entity: validation_failed",
        ),
        (
            "api-key",
            Some(key),
            json!({ "api_key_value": SECRET, "skip_preflight": SECRET }),
            "HTTP status 422 Unprocessable Entity: validation_failed",
        ),
        (
            "api-key of the wrong type",
            Some(anthropic),
            json!({ "api_key_value": format!("sk-ant-admin01-{SECRET}") }),
            "HTTP status 400 Bad Request: key_admin",
        ),
        (
            "wif-credential",
            Some(key),
            json!({ "wif_config": SECRET }),
            "HTTP status 400 Bad Request: invalid_wif_credential_request",
        ),
        (
            "oauth-credential",
            Some(oauth),
            json!({ "oauth_tokens": { "access_token": SECRET }, "project_id": { SECRET: SECRET } }),
            "HTTP status 400 Bad Request: invalid_oauth_credential_request",
        ),
        (
            "google-credential",
            Some(vertex),
            json!({ "google_credential": google, "skip_preflight": SECRET }),
            "HTTP status 400 Bad Request: invalid_google_credential_request",
        ),
        (
            "destination",
            Some(key),
            json!({ "base_url": SECRET }),
            "HTTP status 400 Bad Request: ",
        ),
    ] {
        let existing = existing.map(|(id, revision)| (id.as_str(), *revision));
        let output = run_cli_import(server.admin_addr, "credential", existing, None, body).await;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{route}");
        assert!(output.stdout.is_empty(), "{route}");
        assert!(!stderr.contains(SECRET), "{route}: {stderr}");
        assert!(stderr.contains(words), "{route}: {stderr}");
    }
}

/// Muse Code owns `auth.json` and may add keys to it.
#[tokio::test]
async fn admin_credential_cli_ignores_other_keys_of_a_muse_auth_file() {
    let server = common::spawn_test_server().await;
    let file = json!({
        "schema_version": 1,
        "last_used_provider": "meta",
        "providers": { "meta": { "access_token": "cli-fixture-secret", "mechanism": "oauth" } },
        // An address that no upstream may use stops the import before Meta.
        "base_url": "not a URL",
    });
    let mut create = file.clone();
    create["name"] = json!("cli-muse");
    create["kind"] = json!("muse_oauth");
    let output = run_cli_import(server.admin_addr, "credential", None, None, create).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    // The upstream exists, so only the credential route refused something.
    assert!(stderr.contains("has committed changes"), "{stderr}");
    assert!(stderr.contains("HTTP status 400"), "{stderr}");

    let created = common::admin_get(server.admin_addr, "/admin/v1/upstreams", "admin-token")
        .await
        .unwrap();
    let list: Value = serde_json::from_str(&created.body).unwrap();
    let upstream = list["upstreams"]
        .as_array()
        .unwrap()
        .iter()
        .find(|upstream| upstream["name"] == "cli-muse")
        .unwrap();
    let existing = (
        upstream["id"].as_str().unwrap(),
        upstream["spec_revision"].as_u64().unwrap(),
    );
    let output = run_cli_import(server.admin_addr, "credential", Some(existing), None, file).await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    // No upstream update came first.
    assert!(!stderr.contains("has committed changes"), "{stderr}");
    assert!(stderr.contains("HTTP status 400"), "{stderr}");
}

/// Returns the fields of a credential route as its refusal of an unknown one
/// lists them.
async fn credential_route_fields(
    server: &common::TestServer,
    route: &str,
    credential: &Value,
) -> Vec<String> {
    let mut body = credential.clone();
    body["not_a_field"] = json!(true);
    let answer = reqwest::Client::new()
        .put(format!(
            "http://{}/admin/v1/upstreams/{}/{route}",
            server.admin_addr,
            Uuid::nil()
        ))
        .bearer_auth("admin-token")
        .json(&body)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let (_, expected) = answer
        .split_once("expected one of ")
        .unwrap_or_else(|| panic!("no field list: {answer}"));
    expected
        .split('`')
        .skip(1)
        .step_by(2)
        .map(str::to_owned)
        .collect()
}

/// A field of a credential route that the CLI does not know goes to the
/// upstream update instead, which refuses it or writes it separately.
#[tokio::test]
async fn admin_credential_cli_sends_every_credential_field_to_its_route() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let server = common::spawn_test_server().await;
    let (sender, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let recorder = axum::Router::new().fallback(
        async move |uri: axum::http::Uri, axum::Json(body): axum::Json<Value>| {
            sender.send((uri.path().to_owned(), body)).unwrap();
            axum::http::StatusCode::IM_A_TEAPOT
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let recorder_addr = listener.local_addr().unwrap();
    let _recorder = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        axum::serve(listener, recorder).await.unwrap();
    }));

    let api_key = json!({ "api_key_value": "cli-fixture-secret" });
    let wif = json!({ "wif_config": {
        "version": 1,
        "identity_id": "cli",
        "exchange": {
            "kind": "openai_rfc8693",
            "identity_provider_id": "idp_cli",
            "service_account_id": "sa_cli",
        },
    } });
    let google = json!({ "google_credential": json!({
        "type": "authorized_user",
        "client_id": "cli-client",
        "client_secret": "cli-fixture-secret",
        "refresh_token": "cli-fixture-secret",
    }).to_string() });
    let oauth = json!({ "oauth_tokens": { "access_token": "cli-fixture-secret" } });
    let owned = |fields: &[&str]| fields.iter().map(|field| (*field).to_owned()).collect();
    let api_key_fields = credential_route_fields(&server, "api-key", &api_key).await;
    let wif_fields = credential_route_fields(&server, "wif-credential", &wif).await;
    // These two routes do not list their fields, because their bodies hold secrets.
    let google_fields: Vec<String> = owned(&[
        "google_credential",
        "vertex_credential_type",
        "base_url",
        "clear_base_url",
        "skip_preflight",
    ]);
    let oauth_fields: Vec<String> =
        owned(&["oauth_tokens", "project_id", "base_url", "clear_base_url"]);

    let id = Uuid::new_v4().to_string();
    for (route, credential, fields) in [
        ("api-key", api_key, api_key_fields),
        ("wif-credential", wif, wif_fields),
        ("google-credential", google, google_fields),
        ("oauth-credential", oauth, oauth_fields),
    ] {
        for field in fields {
            let mut body = credential.clone();
            if body.get(&field).is_none() {
                body[&field] = match field.as_str() {
                    "base_url" => json!("https://gateway.example.test"),
                    "vertex_credential_type" => json!("authorized_user"),
                    "fallback_locations" => json!(["us"]),
                    name if name.starts_with("clear_") => json!(true),
                    "skip_preflight" | "allow_unverified" => json!(true),
                    _ => json!("value"),
                };
            }
            let value = body[&field].clone();
            let output =
                run_cli_import(recorder_addr, "credential", Some((&id, 1)), None, body).await;
            assert!(!output.status.success());
            let (path, sent) = requests.try_recv().unwrap_or_else(|_| {
                panic!(
                    "{route} {field}: {}",
                    String::from_utf8_lossy(&output.stderr)
                )
            });
            assert_eq!(
                path,
                format!("/admin/v1/upstreams/{id}/{route}"),
                "{field} went to the wrong route"
            );
            assert_eq!(sent[&field], value, "{route} {field}");
            assert!(requests.try_recv().is_err(), "{route} {field}");
        }
    }

    // On Vertex, `project_id` and `location` are settings of the upstream, and
    // the fallback list is checked against the location written with it.
    let settings = json!({
        "project_id": "project",
        "location": "us-central1",
        "fallback_locations": ["us"],
        "skip_preflight": true,
    });
    let mut body = settings.clone();
    body["wif_config"] = json!({ "exchange": { "kind": "google_sts" } });
    run_cli_import(recorder_addr, "credential", Some((&id, 1)), None, body).await;
    assert_eq!(
        requests.try_recv().unwrap(),
        (format!("/admin/v1/upstreams/{id}"), settings)
    );
}
