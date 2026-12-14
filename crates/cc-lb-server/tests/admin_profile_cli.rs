use std::{path::Path, sync::Arc};

use cc_lb_admin::rbac::reconcile_startup;
use cc_lb_clock::SystemClock;
use cc_lb_config::{AdminAuthConfig, AdminAuthProviderConfig};
use cc_lb_storage_api::MetaStore;
use cc_lb_storage_sqlite::open_sqlite;
use serde_json::Value;

const SELECTOR: &str = "CC_LB_TEST_PROFILE_BEARER";
const RENAMED_SELECTOR: &str = "CC_LB_TEST_PROFILE_BEARER_NEW";

fn write_config(path: &Path, db: &Path, selector: &str) {
    std::fs::write(
        path,
        format!(
            r#"
[storage]
kind = "sqlite"
path = "{}"

[[admin.auth.providers]]
kind = "static_token"
id = "recovery"
token_env = "{selector}"
"#,
            db.display(),
        ),
    )
    .unwrap();
}

async fn show(config: &Path, selector: &str, token: &str) -> Value {
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_cc-lb"))
        .args(["admin-profile", "show", "--config"])
        .arg(config)
        .env_clear()
        .env(selector, token)
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[tokio::test]
async fn m_hash_rotation_ignores_value_but_not_token_env() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("policy.db");
    let original = dir.path().join("original.toml");
    let renamed = dir.path().join("renamed.toml");
    write_config(&original, &db, SELECTOR);
    write_config(&renamed, &db, RENAMED_SELECTOR);

    let storage = open_sqlite(&format!("sqlite://{}", db.display()), Arc::new(SystemClock))
        .await
        .unwrap();
    storage.initialize().await.unwrap();
    reconcile_startup(
        &storage,
        &AdminAuthConfig {
            providers: vec![AdminAuthProviderConfig::StaticToken {
                id: "recovery".into(),
                token_env: SELECTOR.into(),
            }],
        },
        1,
    )
    .await
    .unwrap();

    // Give each CLI invocation its own environment; parallel tests never see these values.
    let before = show(&original, SELECTOR, "synthetic-initial-bearer").await;
    let rotated = show(&original, SELECTOR, "synthetic-rotated-bearer").await;
    assert!(before["loaded_fingerprint"].is_string());
    assert_eq!(rotated, before);
    assert_eq!(before["loaded_fingerprint"], before["stored_fingerprint"]);

    let moved = show(&renamed, RENAMED_SELECTOR, "synthetic-rotated-bearer").await;
    assert_ne!(moved["loaded_fingerprint"], rotated["loaded_fingerprint"]);
    assert_eq!(moved["stored_fingerprint"], before["stored_fingerprint"]);
    assert_eq!(moved["settings_etag"], before["settings_etag"]);
}
