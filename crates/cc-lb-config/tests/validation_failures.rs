use std::env;
use std::ffi::OsString;

use cc_lb_config::{Config, StorageConfig};

struct EnvGuard {
    key: &'static str,
    previous: Option<OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, value: &str) -> Self {
        let previous = env::var_os(key);
        // SAFETY: test-only; single-threaded test runner, no concurrent env access
        unsafe { env::set_var(key, value) };
        Self { key, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        if let Some(previous) = &self.previous {
            // SAFETY: test-only; single-threaded test runner, no concurrent env access
            unsafe { env::set_var(self.key, previous) };
        } else {
            // SAFETY: test-only; single-threaded test runner, no concurrent env access
            unsafe { env::remove_var(self.key) };
        }
    }
}

#[test]
fn federation_rule_audiences_must_belong_to_the_referenced_issuer() {
    for (key, audiences, valid) in [
        ("audiences_any", r#"[" ci ", "ci"]"#, true),
        ("audiences_any", r#"["unknown"]"#, false),
        ("audiences_any", r#"[" "]"#, false),
        ("audiences_any", r#"["\u0000"]"#, false),
        ("audiences_typo", r#"["ci"]"#, false),
    ] {
        let (_dir, path) = crate::common::temp_config(&format!(
            r#"
[[federation.issuers]]
id = "issuer-id"
name = "issuer-name"
issuer_url = "https://oidc.example.test"
inline_jwks = '{{"keys":[]}}'
audiences = ["ci"]

[[federation.rules]]
issuer_id = "issuer-name"
name = "ci"
mapping_mode = "jit_human"
jit_template = {{}}
match_claims = {{ {key} = {audiences} }}
"#,
        ));
        let result = Config::load(&path);
        if valid {
            assert!(result.is_ok(), "{result:?}");
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains(key), "{error}");
        }
    }
}

#[test]
fn federation_issuer_rejects_reserved_or_malformed_fallback_subject_claim() {
    for (claim, valid) in [
        ("common_name", true),
        ("clientId", true),
        ("sub", false),
        ("email", false),
        ("1bad", false),
        ("", false),
    ] {
        let (_dir, path) = crate::common::temp_config(&format!(
            r#"
[[federation.issuers]]
id = "issuer-id"
name = "issuer-name"
issuer_url = "https://oidc.example.test"
inline_jwks = '{{"keys":[]}}'
fallback_subject_claim = "{claim}"
audiences = ["ci"]
"#,
        ));
        let result = Config::load(&path);
        if valid {
            assert!(result.is_ok(), "{result:?}");
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("fallback_subject_claim"), "{error}");
        }
    }
}

#[test]
fn federation_rule_allow_fallback_subject_requires_explicit_principal_and_sub_exact() {
    let (_dir_ok, ok_path) = crate::common::temp_config(
        r#"
[[federation.issuers]]
id = "issuer-id"
name = "issuer-name"
issuer_url = "https://oidc.example.test"
inline_jwks = '{"keys":[]}'
fallback_subject_claim = "common_name"
audiences = ["ci"]

[[federation.rules]]
issuer_id = "issuer-name"
name = "svc-rule"
mapping_mode = "explicit_principal"
target_principal_name = "svc-principal"
match_claims = { sub_exact = "svc-123.access", allow_fallback_subject = true }
"#,
    );
    assert!(Config::load(&ok_path).is_ok());

    let (_dir_jit, jit_path) = crate::common::temp_config(
        r#"
[[federation.issuers]]
id = "issuer-id"
name = "issuer-name"
issuer_url = "https://oidc.example.test"
inline_jwks = '{"keys":[]}'
fallback_subject_claim = "common_name"
audiences = ["ci"]

[[federation.rules]]
issuer_id = "issuer-name"
name = "bad-jit"
mapping_mode = "jit_human"
jit_template = {}
match_claims = { sub_exact = "svc-123.access", allow_fallback_subject = true }
"#,
    );
    let jit_err = Config::load(&jit_path).unwrap_err().to_string();
    assert!(jit_err.contains("allow_fallback_subject"), "{jit_err}");

    let (_dir_no_sub, no_sub_path) = crate::common::temp_config(
        r#"
[[federation.issuers]]
id = "issuer-id"
name = "issuer-name"
issuer_url = "https://oidc.example.test"
inline_jwks = '{"keys":[]}'
fallback_subject_claim = "common_name"
audiences = ["ci"]

[[federation.rules]]
issuer_id = "issuer-name"
name = "bad-no-sub"
mapping_mode = "explicit_principal"
target_principal_name = "svc-principal"
match_claims = { sub_exact = "   ", allow_fallback_subject = true }
"#,
    );
    let no_sub_err = Config::load(&no_sub_path).unwrap_err().to_string();
    assert!(
        no_sub_err.contains("allow_fallback_subject"),
        "{no_sub_err}"
    );
}

#[test]
fn missing_tls_files_fail_with_field_path() {
    let (_dir, path) = crate::common::temp_config(
        r#"[listener.tls]
cert_path = "/definitely/missing/cert.pem"
"#,
    );

    let error = Config::load(&path).unwrap_err().to_string();

    assert!(
        error.contains("listener.tls.cert_path: file not found"),
        "{error}"
    );
}

#[test]
fn missing_sqlite_parent_fails_with_field_path() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    let sqlite_path = dir.path().join("missing").join("storage.sqlite");
    std::fs::write(
        &config_path,
        format!(
            r#"[storage]
kind = "sqlite"
path = "{}"
"#,
            crate::common::toml_path(&sqlite_path)
        ),
    )
    .unwrap();

    let error = Config::load(&config_path).unwrap_err().to_string();

    assert!(
        error.contains("storage.path: parent directory does not exist"),
        "{error}"
    );
}

#[test]
fn encrypted_storage_retains_master_key_env_name() {
    let _guard = EnvGuard::set("CC_LB_TEST_MASTER_KEY_INVALID", "not-a-32-byte-hex-key");
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    std::fs::write(
        &config_path,
        format!(
            r#"[storage]
kind = "sqlite"
path = "{}"

[aead]
key_env = "CC_LB_TEST_MASTER_KEY_INVALID"
            "#,
            crate::common::toml_path(&dir.path().join("credentials.sqlite"))
        ),
    )
    .unwrap();

    let config = Config::load(&config_path).unwrap();

    assert_eq!(config.aead.key_env, "CC_LB_TEST_MASTER_KEY_INVALID");
    assert_eq!(
        config.storage,
        StorageConfig::Sqlite {
            path: dir.path().join("credentials.sqlite")
        }
    );
}

#[test]
fn zero_upstream_affinity_ttl_fails_with_field_path() {
    let (_dir, path) = crate::common::temp_config(
        r#"
[listener]

[upstream_affinity]
ttl_days = 0
"#,
    );

    let error = Config::load(&path).unwrap_err().to_string();

    assert!(
        error.contains(
            "upstream_affinity.ttl_days: upstream affinity TTL must be greater than zero"
        ),
        "{error}"
    );
}

#[test]
fn upstream_affinity_ttl_days_rejects_values_above_u32() {
    let error = toml::from_str::<Config>(
        r#"
[upstream_affinity]
ttl_days = 4294967296
"#,
    )
    .unwrap_err()
    .to_string();

    assert!(error.contains("ttl_days"), "{error}");
}

#[test]
fn admin_auth_cloudflare_access_requires_audience() {
    let (_dir, path) = crate::common::temp_config(
        r#"
[[admin.auth.providers]]
kind = "cloudflare_access"
id = "cf"
team_domain = "https://team.cloudflareaccess.com"
audiences = []
"#,
    );

    let error = Config::load(&path).unwrap_err().to_string();

    assert!(
        error.contains("admin.auth.providers[0].audiences"),
        "{error}"
    );
}

#[test]
fn admin_auth_cloudflare_access_requires_valid_header_name() {
    let (_dir, path) = crate::common::temp_config(
        r#"
[[admin.auth.providers]]
kind = "cloudflare_access"
id = "cf"
team_domain = "https://team.cloudflareaccess.com"
audiences = ["admin"]
header = "Cf Access Jwt"
"#,
    );

    let error = Config::load(&path).unwrap_err().to_string();

    assert!(error.contains("admin.auth.providers[0].header"), "{error}");
}

#[test]
fn request_diagnostics_log_defaults_to_false_when_omitted() {
    let (_dir, path) = crate::common::temp_config("[listener]\n");

    let config = Config::load(&path).unwrap();

    assert!(!config.observability.request_diagnostics_log);
}

#[test]
fn request_diagnostics_log_loads_from_toml() {
    let (_dir, path) = crate::common::temp_config(
        r#"[observability]
request_diagnostics_log = true
"#,
    );

    let config = Config::load(&path).unwrap();

    assert!(config.observability.request_diagnostics_log);
}
#[test]
fn misspelled_request_diagnostics_key_is_rejected() {
    let (_dir, path) =
        crate::common::temp_config("[observability]\nrequest_diagnostic_log = true\n");

    let error = Config::load(&path).unwrap_err().to_string();

    assert!(error.contains("request_diagnostic_log"), "{error}");
}

#[test]
fn zero_tls_handshake_timeout_and_buffered_response_cap_fail_validation() {
    let (_dir, tls_path) = crate::common::temp_config(
        r#"[listener.tls]
cert_path = "/definitely/missing/cert.pem"
key_path = "/definitely/missing/key.pem"
handshake_timeout_secs = 0
"#,
    );
    let tls_cfg: Config = toml::from_str(&std::fs::read_to_string(&tls_path).unwrap()).unwrap();
    let tls_err = tls_cfg
        .validate_without_filesystem()
        .unwrap_err()
        .to_string();
    assert!(
        tls_err.contains("listener.tls.handshake_timeout_secs"),
        "{tls_err}"
    );

    let (_dir2, body_path) = crate::common::temp_config(
        r#"[body]
max_buffered_response_bytes = 0
"#,
    );
    let body_err = Config::load(&body_path).unwrap_err().to_string();
    assert!(
        body_err.contains("body.max_buffered_response_bytes"),
        "{body_err}"
    );
}

#[test]
fn invalid_upstream_connect_timeout_fails_validation() {
    let (_dir, zero_path) = crate::common::temp_config(
        r#"[timeouts]
upstream_connect_secs = 0
"#,
    );
    let zero_err = Config::load(&zero_path).unwrap_err().to_string();
    assert!(
        zero_err.contains("timeouts.upstream_connect_secs"),
        "{zero_err}"
    );

    let (_dir2, exceeding_path) = crate::common::temp_config(
        r#"[timeouts]
upstream_total_secs = 10
upstream_connect_secs = 11
"#,
    );
    let exceeding_err = Config::load(&exceeding_path).unwrap_err().to_string();
    assert!(
        exceeding_err.contains("timeouts.upstream_connect_secs"),
        "{exceeding_err}"
    );

    let (_dir3, zero_total_exceeding_path) = crate::common::temp_config(
        r#"[timeouts]
upstream_total_secs = 0
upstream_connect_secs = 2
"#,
    );
    let zero_total_exceeding_err = Config::load(&zero_total_exceeding_path)
        .unwrap_err()
        .to_string();
    assert!(
        zero_total_exceeding_err.contains("timeouts.upstream_connect_secs"),
        "{zero_total_exceeding_err}"
    );
}

#[test]
fn upstream_keepalive_settings_are_bounded() {
    for (field, value) in [
        ("upstream_keepalive_interval_secs", 3_601),
        ("upstream_keepalive_timeout_secs", 0),
        ("upstream_keepalive_timeout_secs", 3_601),
    ] {
        let (_dir, path) = crate::common::temp_config(&format!("[timeouts]\n{field} = {value}\n"));
        let error = Config::load(&path).unwrap_err().to_string();
        assert!(
            error.contains(&format!("timeouts.{field}")),
            "{value}: {error}"
        );
    }
}

#[test]
fn invalid_public_proxy_url_fails_validation_and_valid_urls_pass() {
    for bad in [
        "   ",
        "ftp://proxy.example.com",
        "https://user:pass@proxy.example.com",
        "https://proxy.example.com?foo=bar",
        "https://proxy.example.com#frag",
        "https://proxy.example.com/{bad}",
        "https://proxy.example.com/with space",
    ] {
        let (_dir, path) = crate::common::temp_config(&format!(
            "[listener]\npublic_proxy_url = {}\n",
            toml::Value::String(bad.to_owned())
        ));
        let err = Config::load(&path).unwrap_err().to_string();
        assert!(err.contains("listener.public_proxy_url"), "{bad}: {err}");
    }

    for (raw, expected) in [
        ("https://proxy.example.com/", "https://proxy.example.com"),
        (
            "http://192.168.1.10:8080/edge/",
            "http://192.168.1.10:8080/edge",
        ),
        ("https://[::1]:8080/", "https://[::1]:8080"),
    ] {
        let (_dir, path) = crate::common::temp_config(&format!(
            "[listener]\npublic_proxy_url = {}\n",
            toml::Value::String(raw.to_owned())
        ));
        let cfg = Config::load(&path).expect("valid public_proxy_url");
        assert_eq!(
            cfg.listener.normalized_public_proxy_url().as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn start_refuses_pool_settings_no_connection_can_be_made_with() {
    for (field, config) in [
        (
            "storage.path",
            "[storage]\nkind = \"sqlite\"\npath = \"\"\n",
        ),
        ("aead.key_env", "[aead]\nkey_env = \"\"\n"),
        (
            "scheduler.separate_pool.acquire_timeout_secs",
            "[scheduler.separate_pool]\nacquire_timeout_secs = 0\n",
        ),
        (
            "storage.pool.max_connections",
            "[storage]\nkind = \"postgres\"\nurl = \"postgres://db/cc_lb\"\npool = { max_connections = 0 }\n",
        ),
    ] {
        let (_dir, path) = crate::common::temp_config(config);
        let error = Config::load(&path).unwrap_err().to_string();
        assert!(error.starts_with(field), "{field}: {error}");
    }
}

#[test]
fn otlp_endpoint_without_a_scheme_needs_the_exporter_to_be_insecure() {
    let (_dir, path) =
        crate::common::temp_config("[observability]\notlp_endpoint = \"otel:4317\"\n");
    let error = Config::load(&path).unwrap_err().to_string();
    assert!(error.starts_with("observability.otlp_endpoint"), "{error}");

    let _insecure = EnvGuard::set("OTEL_EXPORTER_OTLP_TRACES_INSECURE", "True");
    Config::load(&path).expect("the exporter reads it as http://otel:4317");
}
