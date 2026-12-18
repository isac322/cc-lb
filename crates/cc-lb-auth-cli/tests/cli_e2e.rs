use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use tempfile::TempDir;

type RequestHandler =
    Box<dyn Fn(&str, &str, &str) -> (u16, Vec<(String, String)>, Vec<u8>) + Send + Sync + 'static>;

struct MockHttpServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockHttpServer {
    fn start(handler: RequestHandler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        listener.set_nonblocking(true).expect("set_nonblocking");
        let addr = listener.local_addr().expect("local_addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handler = Arc::new(handler);

        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let handler = Arc::clone(&handler);
                        thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let mut reader =
                                BufReader::new(stream.try_clone().expect("clone stream"));
                            let mut request_line = String::new();
                            if reader.read_line(&mut request_line).is_err()
                                || request_line.is_empty()
                            {
                                return;
                            }
                            let mut parts = request_line.split_whitespace();
                            let method = parts.next().unwrap_or("");
                            let target = parts.next().unwrap_or("");
                            let path_only = target.split('?').next().unwrap_or(target);

                            let mut content_length = 0usize;
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).is_err() {
                                    return;
                                }
                                let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
                                if trimmed.is_empty() {
                                    break;
                                }
                                if let Some((k, v)) = trimmed.split_once(':')
                                    && k.eq_ignore_ascii_case("content-length")
                                {
                                    content_length = v.trim().parse().unwrap_or(0);
                                }
                            }

                            let mut body_bytes = vec![0u8; content_length];
                            if content_length > 0 && reader.read_exact(&mut body_bytes).is_err() {
                                return;
                            }
                            let body_str = String::from_utf8_lossy(&body_bytes).into_owned();

                            let (status, headers, resp_body) =
                                handler(method, path_only, &body_str);
                            let reason = match status {
                                200 => "OK",
                                302 => "Found",
                                400 => "Bad Request",
                                404 => "Not Found",
                                503 => "Service Unavailable",
                                _ => "Status",
                            };
                            let mut head = format!(
                                "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                                resp_body.len()
                            );
                            for (k, v) in headers {
                                head.push_str(&format!("{k}: {v}\r\n"));
                            }
                            head.push_str("\r\n");
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(&resp_body);
                            let _ = stream.flush();
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn fake_jwt_with_exp(exp: u64, sub: &str) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"EdDSA","typ":"at+jwt"}"#);
    let payload_json = format!(r#"{{"sub":"{sub}","exp":{exp}}}"#);
    let payload = URL_SAFE_NO_PAD.encode(payload_json.as_bytes());
    format!("{header}.{payload}.sig_placeholder")
}

fn write_private_file(path: &Path, contents: &str) {
    std::fs::write(path, contents).expect("write file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod 600");
    }
}

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_cc-lb-auth")
}

#[test]
fn command_and_file_bridges_emit_raw_token_avoid_shell_and_skip_keyring() {
    let dir = TempDir::new().expect("tempdir");
    let cache_dir = dir.path().join("cache");
    let expected_token = fake_jwt_with_exp(4_102_444_800, "p-cmd");
    let seen_assertions = Arc::new(Mutex::new(Vec::<String>::new()));

    let proxy = MockHttpServer::start({
        let expected_token = expected_token.clone();
        let seen_assertions = Arc::clone(&seen_assertions);
        Box::new(move |method, path, body| {
            assert_eq!(method, "POST");
            assert_eq!(path, "/v1/oauth/token");
            let v: serde_json::Value = serde_json::from_str(body).expect("json body");
            assert_eq!(
                v["grant_type"],
                "urn:ietf:params:oauth:grant-type:jwt-bearer"
            );
            seen_assertions
                .lock()
                .unwrap()
                .push(v["assertion"].as_str().unwrap().to_owned());
            let json = serde_json::json!({
                "access_token": expected_token,
                "token_type": "Bearer",
                "expires_in": 900
            });
            (
                200,
                vec![("Content-Type".to_owned(), "application/json".to_owned())],
                json.to_string().into_bytes(),
            )
        })
    });

    // External command bridge passing shell metacharacters literally as argv[1]:
    // `printf %s "<arg>"` proves execve does not pass through `/bin/sh -c`.
    let assertion_file = dir.path().join("idp.jwt");
    write_private_file(&assertion_file, "file-idp-jwt");

    let cfg_path = dir.path().join("config.toml");
    let cfg_toml = format!(
        r#"
default_profile = "cmd"

[profiles.cmd]
proxy_url = "{url}"
allow_insecure_http = true
assertion_command = ["/usr/bin/printf", "%s", "idp-assertion; echo SHELL_INJECTION"]

[profiles.file]
proxy_url = "{url}"
allow_insecure_http = true
assertion_file = "{file_path}"
"#,
        url = proxy.base_url(),
        file_path = assertion_file.display()
    );
    write_private_file(&cfg_path, &cfg_toml);

    // 1. In-process invocation verifies keyring_init_count stays strictly 0!
    let before_init = cc_lb_auth_cli::keyring_store::keyring_init_count();
    let mut out = Vec::new();
    let mut err = Vec::new();
    cc_lb_auth_cli::run_from_args(
        [
            "token",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--profile",
            "cmd",
        ],
        &mut out,
        &mut err,
    )
    .expect("command bridge token");
    assert_eq!(String::from_utf8(out).unwrap(), expected_token);
    assert_eq!(
        cc_lb_auth_cli::keyring_store::keyring_init_count(),
        before_init,
        "command profile must never initialize keyring"
    );

    // 2. Binary execution check for file profile (raw stdout, no trailing log noise)
    let out_file = Command::new(bin_path())
        .args([
            "token",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--profile",
            "file",
        ])
        .output()
        .expect("run file profile");
    assert!(out_file.status.success(), "{:?}", out_file);
    assert_eq!(String::from_utf8(out_file.stdout).unwrap(), expected_token);
    assert_eq!(
        *seen_assertions.lock().unwrap(),
        vec![
            "idp-assertion; echo SHELL_INJECTION".to_owned(),
            "file-idp-jwt".to_owned()
        ]
    );
}

#[test]
fn eight_parallel_token_invocations_serialize_via_file_lock_to_single_exchange() {
    let dir = TempDir::new().expect("tempdir");
    let cache_dir = dir.path().join("cache");
    let exchange_calls = Arc::new(AtomicUsize::new(0));
    let expected_token = fake_jwt_with_exp(4_102_444_800, "p-parallel");

    let proxy = MockHttpServer::start({
        let calls = Arc::clone(&exchange_calls);
        let expected_token = expected_token.clone();
        Box::new(move |_, path, _| {
            assert_eq!(path, "/v1/oauth/token");
            calls.fetch_add(1, Ordering::AcqRel);
            thread::sleep(Duration::from_millis(60));
            let json = serde_json::json!({
                "access_token": expected_token,
                "token_type": "Bearer",
                "expires_in": 900
            });
            (
                200,
                vec![("Content-Type".to_owned(), "application/json".to_owned())],
                json.to_string().into_bytes(),
            )
        })
    });

    let assertion_file = dir.path().join("idp.jwt");
    write_private_file(&assertion_file, "parallel-idp-jwt");
    let cfg_path = dir.path().join("config.toml");
    write_private_file(
        &cfg_path,
        &format!(
            r#"
default_profile = "parallel"
[profiles.parallel]
proxy_url = "{}"
allow_insecure_http = true
assertion_file = "{}"
"#,
            proxy.base_url(),
            assertion_file.display()
        ),
    );

    let handles: Vec<_> = (0..8)
        .map(|_| {
            let cfg = cfg_path.clone();
            let cache = cache_dir.clone();
            thread::spawn(move || {
                let output = Command::new(bin_path())
                    .args([
                        "token",
                        "--config",
                        cfg.to_str().unwrap(),
                        "--cache-dir",
                        cache.to_str().unwrap(),
                    ])
                    .output()
                    .expect("run cc-lb-auth");
                assert!(
                    output.status.success(),
                    "stderr: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                String::from_utf8(output.stdout).unwrap()
            })
        })
        .collect();

    for h in handles {
        assert_eq!(h.join().expect("join"), expected_token);
    }
    assert_eq!(
        exchange_calls.load(Ordering::Acquire),
        1,
        "8 concurrent processes must serialize into exactly 1 proxy exchange"
    );
}

#[test]
fn oidc_pkce_state_mismatch_rejected_and_valid_login_token_status_logout_flow() {
    let dir = TempDir::new().expect("tempdir");
    let cache_dir = dir.path().join("cache");
    let oidc_token_calls = Arc::new(AtomicUsize::new(0));
    let proxy_token = fake_jwt_with_exp(4_102_444_800, "p-oidc");

    let server_url_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let idp_and_proxy = MockHttpServer::start({
        let url_holder = Arc::clone(&server_url_holder);
        let oidc_calls = Arc::clone(&oidc_token_calls);
        let proxy_token = proxy_token.clone();
        Box::new(move |method, path, body| {
            let base = url_holder.lock().unwrap().clone();
            match (method, path) {
                ("GET", "/.well-known/openid-configuration") => {
                    let doc = serde_json::json!({
                        "issuer": base,
                        "authorization_endpoint": format!("{base}/authorize"),
                        "token_endpoint": format!("{base}/oidc/token"),
                        "device_authorization_endpoint": format!("{base}/device_authorization"),
                    });
                    (
                        200,
                        vec![("Content-Type".to_owned(), "application/json".to_owned())],
                        doc.to_string().into_bytes(),
                    )
                }
                ("POST", "/oidc/token") => {
                    oidc_calls.fetch_add(1, Ordering::AcqRel);
                    let params: HashMap<String, String> =
                        url::form_urlencoded::parse(body.as_bytes())
                            .into_owned()
                            .collect();
                    let grant = params.get("grant_type").map(String::as_str).unwrap_or("");
                    match grant {
                        "authorization_code" => {
                            let res = serde_json::json!({
                                "refresh_token": "refresh-secret-12345",
                                "id_token": "id-jwt-from-code"
                            });
                            (
                                200,
                                vec![("Content-Type".to_owned(), "application/json".to_owned())],
                                res.to_string().into_bytes(),
                            )
                        }
                        "refresh_token" => {
                            assert_eq!(
                                params.get("refresh_token").map(String::as_str),
                                Some("refresh-secret-12345")
                            );
                            let res = serde_json::json!({
                                "refresh_token": "refresh-secret-12345",
                                "id_token": "refreshed-id-jwt"
                            });
                            (
                                200,
                                vec![("Content-Type".to_owned(), "application/json".to_owned())],
                                res.to_string().into_bytes(),
                            )
                        }
                        _ => (
                            400,
                            vec![],
                            br#"{"error":"unsupported_grant_type"}"#.to_vec(),
                        ),
                    }
                }
                ("POST", "/v1/oauth/token") => {
                    let v: serde_json::Value = serde_json::from_str(body).unwrap();
                    assert_eq!(v["assertion"], "refreshed-id-jwt");
                    let res = serde_json::json!({
                        "access_token": proxy_token,
                        "token_type": "Bearer",
                        "expires_in": 900
                    });
                    (
                        200,
                        vec![("Content-Type".to_owned(), "application/json".to_owned())],
                        res.to_string().into_bytes(),
                    )
                }
                _ => (404, vec![], b"not found".to_vec()),
            }
        })
    });
    *server_url_holder.lock().unwrap() = idp_and_proxy.base_url();

    let cfg_path = dir.path().join("config.toml");
    write_private_file(
        &cfg_path,
        &format!(
            r#"
default_profile = "dev"
[profiles.dev]
proxy_url = "{url}"
allow_insecure_http = true
keyring_backend = "file-0600"

[profiles.dev.oidc]
issuer_url = "{url}"
client_id = "cc-lb-cli-test"
"#,
            url = idp_and_proxy.base_url()
        ),
    );

    // 1. State mismatch must reject callback and never hit /oidc/token
    let mut bad_child = Command::new(bin_path())
        .args([
            "login",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--no-browser",
        ])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn login");
    let mut bad_stderr = BufReader::new(bad_child.stderr.take().unwrap());
    let auth_url_str = read_auth_url_from_stderr(&mut bad_stderr);
    let parsed_auth = url::Url::parse(&auth_url_str).unwrap();
    let params: HashMap<String, String> = parsed_auth.query_pairs().into_owned().collect();
    let redirect_uri = params.get("redirect_uri").unwrap();
    let bad_cb = format!("{redirect_uri}?code=evil-code&state=wrong-state");
    let agent = cc_lb_auth_cli::http::build_agent();
    let cb_resp = agent.get(&bad_cb).call().unwrap();
    assert_eq!(cb_resp.status().as_u16(), 400);
    let bad_status = bad_child.wait().unwrap();
    assert!(!bad_status.success());
    assert_eq!(oidc_token_calls.load(Ordering::Acquire), 0);

    // 2. Valid state completes PKCE login
    let mut ok_child = Command::new(bin_path())
        .args([
            "login",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--no-browser",
        ])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn login");
    let mut ok_stderr = BufReader::new(ok_child.stderr.take().unwrap());
    let ok_auth_url = read_auth_url_from_stderr(&mut ok_stderr);
    let ok_parsed = url::Url::parse(&ok_auth_url).unwrap();
    let ok_params: HashMap<String, String> = ok_parsed.query_pairs().into_owned().collect();
    let ok_cb = format!(
        "{}?code=good-code&state={}",
        ok_params.get("redirect_uri").unwrap(),
        ok_params.get("state").unwrap()
    );
    let cb_ok_resp = agent.get(&ok_cb).call().unwrap();
    assert_eq!(cb_ok_resp.status().as_u16(), 200);
    assert!(ok_child.wait().unwrap().success());

    // 3. Exchange proxy token via stored refresh_token
    let tok_out = Command::new(bin_path())
        .args([
            "token",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(tok_out.status.success());
    assert_eq!(String::from_utf8(tok_out.stdout).unwrap(), proxy_token);

    // 4. `status` never outputs raw access_token or refresh_token
    let status_out = Command::new(bin_path())
        .args([
            "status",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    assert!(status_out.status.success());
    let status_text = String::from_utf8(status_out.stdout).unwrap();
    assert!(!status_text.contains(&proxy_token));
    assert!(!status_text.contains("refresh-secret-12345"));
    let status_json: serde_json::Value = serde_json::from_str(&status_text).unwrap();
    assert_eq!(status_json["cached_token_valid"], true);
    assert_eq!(status_json["oidc_session_present"], true);

    // 5. `logout` clears both cache and keyring secret
    let logout_out = Command::new(bin_path())
        .args([
            "logout",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(logout_out.status.success());

    let after_logout = Command::new(bin_path())
        .args([
            "status",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    let after_json: serde_json::Value = serde_json::from_slice(&after_logout.stdout).unwrap();
    assert_eq!(after_json["cached_token_present"], false);
    assert_eq!(after_json["oidc_session_present"], false);
}

#[test]
fn device_code_login_handles_authorization_pending_then_succeeds() {
    let dir = TempDir::new().expect("tempdir");
    let cache_dir = dir.path().join("cache");
    let polls = Arc::new(AtomicUsize::new(0));
    let url_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));

    let server = MockHttpServer::start({
        let url_holder = Arc::clone(&url_holder);
        let polls = Arc::clone(&polls);
        Box::new(move |method, path, _| {
            let base = url_holder.lock().unwrap().clone();
            match (method, path) {
                ("GET", "/.well-known/openid-configuration") => {
                    let doc = serde_json::json!({
                        "issuer": base,
                        "token_endpoint": format!("{base}/oidc/token"),
                        "device_authorization_endpoint": format!("{base}/device")
                    });
                    (200, vec![], doc.to_string().into_bytes())
                }
                ("POST", "/device") => {
                    let res = serde_json::json!({
                        "device_code": "dev-123",
                        "user_code": "ABCD-EFGH",
                        "verification_uri": format!("{base}/verify"),
                        "expires_in": 120,
                        "interval": 1
                    });
                    (200, vec![], res.to_string().into_bytes())
                }
                ("POST", "/oidc/token") => {
                    let n = polls.fetch_add(1, Ordering::AcqRel);
                    if n < 2 {
                        (
                            400,
                            vec![],
                            br#"{"error":"authorization_pending"}"#.to_vec(),
                        )
                    } else {
                        let res = serde_json::json!({
                            "refresh_token": "dev-refresh",
                            "id_token": "dev-id-jwt"
                        });
                        (200, vec![], res.to_string().into_bytes())
                    }
                }
                _ => (404, vec![], vec![]),
            }
        })
    });
    *url_holder.lock().unwrap() = server.base_url();

    let cfg_path = dir.path().join("config.toml");
    write_private_file(
        &cfg_path,
        &format!(
            r#"
default_profile = "dev"
[profiles.dev]
proxy_url = "{url}"
allow_insecure_http = true
keyring_backend = "file-0600"
[profiles.dev.oidc]
issuer_url = "{url}"
client_id = "cc-lb-cli-test"
"#,
            url = server.base_url()
        ),
    );

    let out = Command::new(bin_path())
        .args([
            "login",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--device-code",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let err_str = String::from_utf8(out.stderr).unwrap();
    assert!(err_str.contains("ABCD-EFGH"));
    assert_eq!(polls.load(Ordering::Acquire), 3);
}

#[test]
fn hardening_rejects_world_writable_config_symlink_cache_redirects_oversized_and_recovers_corrupt_cache()
 {
    let dir = TempDir::new().expect("tempdir");
    let cache_dir = dir.path().join("cache");
    std::fs::create_dir_all(&cache_dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cache_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    }

    let mode = Arc::new(Mutex::new("ok".to_owned()));
    let recovered_jwt = fake_jwt_with_exp(4_102_444_800, "p-recovered");
    let server = MockHttpServer::start({
        let mode = Arc::clone(&mode);
        let recovered_jwt = recovered_jwt.clone();
        Box::new(move |_, _, _| match mode.lock().unwrap().as_str() {
            "redirect" => (
                302,
                vec![("Location".to_owned(), "http://127.0.0.1:9/steal".to_owned())],
                b"redirect".to_vec(),
            ),
            "oversize" => (200, vec![], vec![b'a'; 70_000]),
            "503" => (
                503,
                vec![],
                br#"{"error":"temporarily_unavailable"}"#.to_vec(),
            ),
            _ => {
                let res = serde_json::json!({
                    "access_token": recovered_jwt,
                    "token_type": "Bearer",
                    "expires_in": 900
                });
                (200, vec![], res.to_string().into_bytes())
            }
        })
    });

    let assertion_file = dir.path().join("idp.jwt");
    write_private_file(&assertion_file, "secret-idp-assertion");

    let cfg_path = dir.path().join("config.toml");
    write_private_file(
        &cfg_path,
        &format!(
            r#"
default_profile = "sec"
[profiles.sec]
proxy_url = "{}"
allow_insecure_http = true
assertion_file = "{}"
"#,
            server.base_url(),
            assertion_file.display()
        ),
    );

    // 1. World-writable config rejected
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cfg_path, std::fs::Permissions::from_mode(0o666)).unwrap();
        let bad_perm = Command::new(bin_path())
            .args([
                "token",
                "--config",
                cfg_path.to_str().unwrap(),
                "--cache-dir",
                cache_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(!bad_perm.status.success());
        assert!(String::from_utf8_lossy(&bad_perm.stderr).contains("600"));
        std::fs::set_permissions(&cfg_path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    // 2. HTTP 302 redirect rejected (no redirect follow)
    *mode.lock().unwrap() = "redirect".to_owned();
    let redir_out = Command::new(bin_path())
        .args([
            "token",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!redir_out.status.success());
    assert!(!String::from_utf8_lossy(&redir_out.stderr).contains("secret-idp-assertion"));

    // 3. Oversized >64 KiB response rejected
    *mode.lock().unwrap() = "oversize".to_owned();
    let over_out = Command::new(bin_path())
        .args([
            "token",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!over_out.status.success());

    // 4. Backend 503 fails gracefully without printing assertion
    *mode.lock().unwrap() = "503".to_owned();
    let err_out = Command::new(bin_path())
        .args([
            "token",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!err_out.status.success());
    assert!(!String::from_utf8_lossy(&err_out.stderr).contains("secret-idp-assertion"));

    // 5. Corrupt JSON cache file auto-heals on next valid request
    *mode.lock().unwrap() = "ok".to_owned();
    let loaded = cc_lb_auth_cli::config::LoadedConfig::load(Some(&cfg_path), None).unwrap();
    let key = cc_lb_auth_cli::cache::profile_cache_key(
        &loaded.config_path,
        &loaded.profile_name,
        &loaded.profile,
    );
    let cache_path = cc_lb_auth_cli::cache::cache_file_path(&cache_dir, &key);
    write_private_file(&cache_path, "{corrupt-json!!!");
    let healed_out = Command::new(bin_path())
        .args([
            "token",
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(healed_out.status.success());
    assert_eq!(String::from_utf8(healed_out.stdout).unwrap(), recovered_jwt);

    // 6. Symlink planted at cache path fails closed (O_NOFOLLOW)
    #[cfg(unix)]
    {
        std::fs::remove_file(&cache_path).unwrap();
        let decoy = dir.path().join("decoy.txt");
        write_private_file(&decoy, "decoy");
        std::os::unix::fs::symlink(&decoy, &cache_path).unwrap();
        let sym_out = Command::new(bin_path())
            .args([
                "token",
                "--config",
                cfg_path.to_str().unwrap(),
                "--cache-dir",
                cache_dir.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(!sym_out.status.success());
        assert!(String::from_utf8_lossy(&sym_out.stderr).contains("symlink"));
        assert_eq!(std::fs::read_to_string(&decoy).unwrap(), "decoy");
    }
}

fn read_auth_url_from_stderr(reader: &mut dyn BufRead) -> String {
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).expect("read stderr line");
        assert!(n > 0, "EOF before auth URL printed");
        let trimmed = line.trim();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            return trimmed.to_owned();
        }
    }
}

#[test]
fn oidc_sessions_isolate_by_config_issuer_and_invalidate_cache_on_relogin() {
    let dir = TempDir::new().expect("tempdir");
    let cache_dir = dir.path().join("cache");
    let mode = Arc::new(Mutex::new("acct-a".to_owned()));
    let oidc_refresh_hits = Arc::new(AtomicUsize::new(0));
    let url_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));

    let id_token_a = fake_jwt_with_exp(4_102_444_800, "idp-user-a");
    let id_token_b = fake_jwt_with_exp(4_102_444_800, "idp-user-b");
    let proxy_tok_a = fake_jwt_with_exp(4_102_444_800, "proxy-a");
    let proxy_tok_b = fake_jwt_with_exp(4_102_444_800, "proxy-b");

    let srv = MockHttpServer::start({
        let url_holder = Arc::clone(&url_holder);
        let mode = Arc::clone(&mode);
        let oidc_refresh_hits = Arc::clone(&oidc_refresh_hits);
        let id_token_a = id_token_a.clone();
        let id_token_b = id_token_b.clone();
        let proxy_tok_a = proxy_tok_a.clone();
        let proxy_tok_b = proxy_tok_b.clone();
        Box::new(move |method, path, body| {
            let base = url_holder.lock().unwrap().clone();
            match (method, path) {
                ("GET", "/.well-known/openid-configuration") => (
                    200,
                    vec![],
                    serde_json::json!({
                        "issuer": base,
                        "token_endpoint": format!("{base}/oidc/token"),
                        "device_authorization_endpoint": format!("{base}/device"),
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("POST", "/device") => (
                    200,
                    vec![],
                    serde_json::json!({
                        "device_code": "dc-1",
                        "user_code": "USER-1",
                        "verification_uri": format!("{base}/verify"),
                        "expires_in": 120,
                        "interval": 1,
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("POST", "/oidc/token") => {
                    if body.contains("grant_type=refresh_token") {
                        oidc_refresh_hits.fetch_add(1, Ordering::AcqRel);
                        // Refresh omits id_token and returns rotated refresh_token + opaque access_token.
                        return (
                            200,
                            vec![],
                            serde_json::json!({
                                "refresh_token": "rotated-rt-2",
                                "access_token": "opaque-at",
                            })
                            .to_string()
                            .into_bytes(),
                        );
                    }
                    let id_tok = if *mode.lock().unwrap() == "acct-a" {
                        id_token_a.clone()
                    } else {
                        id_token_b.clone()
                    };
                    (
                        200,
                        vec![],
                        serde_json::json!({
                            "refresh_token": "rt-initial",
                            "id_token": id_tok,
                        })
                        .to_string()
                        .into_bytes(),
                    )
                }
                ("POST", "/v1/oauth/token") => {
                    let v: serde_json::Value = serde_json::from_str(body).unwrap();
                    let assertion = v["assertion"].as_str().unwrap();
                    let out = if assertion == id_token_b {
                        proxy_tok_b.clone()
                    } else {
                        proxy_tok_a.clone()
                    };
                    (
                        200,
                        vec![],
                        serde_json::json!({
                            "access_token": out,
                            "token_type": "Bearer",
                            "expires_in": 900,
                        })
                        .to_string()
                        .into_bytes(),
                    )
                }
                _ => (404, vec![], vec![]),
            }
        })
    });
    *url_holder.lock().unwrap() = srv.base_url();

    let cfg_a = dir.path().join("cfg_a.toml");
    let cfg_b = dir.path().join("cfg_b.toml");
    for (cfg, cid) in [(&cfg_a, "client-a"), (&cfg_b, "client-b")] {
        write_private_file(
            cfg,
            &format!(
                r#"
default_profile = "work"
[profiles.work]
proxy_url = "{url}"
allow_insecure_http = true
keyring_backend = "file-0600"
[profiles.work.oidc]
issuer_url = "{url}"
client_id = "{cid}"
"#,
                url = srv.base_url()
            ),
        );
    }

    // 1. Login on cfg_a as acct-a, then fetch `token` -> should reuse unexpired id_token (0 refresh hits).
    let login_a = Command::new(bin_path())
        .args([
            "login",
            "--config",
            cfg_a.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--device-code",
        ])
        .output()
        .unwrap();
    assert!(login_a.status.success());

    let tok_a = Command::new(bin_path())
        .args([
            "token",
            "--config",
            cfg_a.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(tok_a.status.success());
    assert_eq!(String::from_utf8(tok_a.stdout).unwrap(), proxy_tok_a);
    assert_eq!(
        oidc_refresh_hits.load(Ordering::Acquire),
        0,
        "valid cached id_token must be reused without hitting OIDC refresh endpoint"
    );

    // 2. Same profile name ("work") in cfg_b (different config_path + client_id) has NO OIDC session.
    let status_b = Command::new(bin_path())
        .args([
            "status",
            "--config",
            cfg_b.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--json",
        ])
        .output()
        .unwrap();
    let status_b_json: serde_json::Value = serde_json::from_slice(&status_b.stdout).unwrap();
    assert_eq!(status_b_json["oidc_session_present"], false);
    assert_eq!(status_b_json["cached_token_present"], false);

    // 3. Re-login on cfg_a as acct-b invalidates cached proxy token, so `token` returns proxy_tok_b.
    *mode.lock().unwrap() = "acct-b".to_owned();
    let login_a2 = Command::new(bin_path())
        .args([
            "login",
            "--config",
            cfg_a.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
            "--device-code",
        ])
        .output()
        .unwrap();
    assert!(login_a2.status.success());

    let tok_a2 = Command::new(bin_path())
        .args([
            "token",
            "--config",
            cfg_a.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(tok_a2.status.success());
    assert_eq!(
        String::from_utf8(tok_a2.stdout).unwrap(),
        proxy_tok_b,
        "re-login must invalidate previous account's cached proxy token"
    );

    // 4. Deleting the OIDC secret (simulating logout from another --cache-dir sharing a native
    //    keyring) must prevent stale cached proxy_tok_b from still being served.
    for entry in std::fs::read_dir(&cache_dir).unwrap() {
        let p = entry.unwrap().path();
        if p.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("oidc-") && n.ends_with(".secret.json"))
        {
            std::fs::remove_file(p).unwrap();
        }
    }
    let tok_after_remote_logout = Command::new(bin_path())
        .args([
            "token",
            "--config",
            cfg_a.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        !tok_after_remote_logout.status.success(),
        "stale cached proxy token must be invalidated once OIDC session is cleared"
    );
}

/// Builds the kubelet `AtomicWriter` layout used by projected ServiceAccount token,
/// ConfigMap, and Secret volumes: `<dir>/<name> -> ..data/<name>`, `..data -> <ts>/`.
#[cfg(unix)]
fn k8s_atomic_writer_publish(dir: &Path, ts: &str, files: &[(&str, &str, u32)]) {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let ts_dir = dir.join(ts);
    std::fs::create_dir(&ts_dir).expect("mkdir ts");
    for (name, contents, mode) in files {
        let target = ts_dir.join(name);
        std::fs::write(&target, contents).expect("write mounted file");
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(*mode)).expect("chmod");
        let link = dir.join(name);
        if std::fs::symlink_metadata(&link).is_err() {
            symlink(Path::new("..data").join(name), &link).expect("symlink file");
        }
    }
    let tmp = dir.join("..data_tmp");
    symlink(ts, &tmp).expect("symlink ..data_tmp");
    std::fs::rename(&tmp, dir.join("..data")).expect("swap ..data");
}

#[cfg(unix)]
#[test]
fn kubernetes_atomic_writer_mounts_work_for_config_and_assertion_file() {
    let dir = TempDir::new().expect("tempdir");
    let cache_dir = dir.path().join("cache");
    let token_mount = dir.path().join("sa-token");
    let config_mount = dir.path().join("cc-lb-auth");
    std::fs::create_dir(&token_mount).unwrap();
    std::fs::create_dir(&config_mount).unwrap();

    let seen_assertions = Arc::new(Mutex::new(Vec::<String>::new()));
    let proxy_token = fake_jwt_with_exp(4_102_444_800, "p-k8s");
    let proxy = MockHttpServer::start({
        let seen_assertions = Arc::clone(&seen_assertions);
        let proxy_token = proxy_token.clone();
        Box::new(move |method, path, body| {
            assert_eq!((method, path), ("POST", "/v1/oauth/token"));
            let v: serde_json::Value = serde_json::from_str(body).expect("json body");
            seen_assertions
                .lock()
                .unwrap()
                .push(v["assertion"].as_str().unwrap().to_owned());
            let json = serde_json::json!({
                "access_token": proxy_token,
                "token_type": "Bearer",
                "expires_in": 900
            });
            (200, vec![], json.to_string().into_bytes())
        })
    });

    let token_path = token_mount.join("token");
    let cfg_path = config_mount.join("config.toml");
    let cfg_toml = format!(
        "default_profile = \"k8s\"\n\n[profiles.k8s]\nproxy_url = \"{url}\"\nallow_insecure_http = true\nassertion_file = \"{token}\"\n",
        url = proxy.base_url(),
        token = token_path.display()
    );
    k8s_atomic_writer_publish(
        &token_mount,
        "..2026_12_08_00_00_00.000000001",
        &[("token", "sa-token-v1\n", 0o600)],
    );
    // ConfigMap-style read-only file. Root ownership is covered by unit tests because
    // this test cannot chown to root.
    k8s_atomic_writer_publish(
        &config_mount,
        "..2026_12_08_00_00_00.000000002",
        &[("config.toml", cfg_toml.as_str(), 0o444)],
    );
    for link in [&token_path, &cfg_path] {
        assert!(
            std::fs::symlink_metadata(link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    let run = |args: &[&str]| {
        let mut full = args.to_vec();
        full.extend([
            "--config",
            cfg_path.to_str().unwrap(),
            "--cache-dir",
            cache_dir.to_str().unwrap(),
        ]);
        Command::new(bin_path())
            .args(&full)
            .output()
            .expect("run cc-lb-auth")
    };

    let token_out = run(&["token"]);
    assert!(token_out.status.success(), "{token_out:?}");
    assert_eq!(String::from_utf8(token_out.stdout).unwrap(), proxy_token);

    let status_out = run(&["status"]);
    assert!(status_out.status.success(), "{status_out:?}");
    let status_text = String::from_utf8(status_out.stdout).unwrap();
    assert!(
        !status_text.contains(&proxy_token),
        "status leaked the token"
    );
    assert!(
        !status_text.contains("sa-token-v1"),
        "status leaked the assertion"
    );

    // Kubelet rotates both mounts by swapping `..data`; the cached token is still keyed to
    // the same config identity, and a forced refresh reads the rotated assertion.
    k8s_atomic_writer_publish(
        &token_mount,
        "..2026_12_08_01_00_00.000000001",
        &[("token", "sa-token-v2\n", 0o600)],
    );
    k8s_atomic_writer_publish(
        &config_mount,
        "..2026_12_08_01_00_00.000000002",
        &[("config.toml", cfg_toml.as_str(), 0o444)],
    );
    let cached_out = run(&["token"]);
    assert!(cached_out.status.success(), "{cached_out:?}");
    assert_eq!(
        seen_assertions.lock().unwrap().len(),
        1,
        "cache hit expected"
    );
    let refreshed = run(&["token", "--force-refresh"]);
    assert!(refreshed.status.success(), "{refreshed:?}");
    assert_eq!(
        *seen_assertions.lock().unwrap(),
        vec!["sa-token-v1".to_owned(), "sa-token-v2".to_owned()]
    );

    // A group-writable config is still refused through the symlink chain.
    k8s_atomic_writer_publish(
        &config_mount,
        "..2026_12_08_02_00_00.000000002",
        &[("config.toml", cfg_toml.as_str(), 0o664)],
    );
    let writable = run(&["token"]);
    assert!(!writable.status.success());
    assert!(
        String::from_utf8_lossy(&writable.stderr).contains("group/world-writable"),
        "{writable:?}"
    );
}

#[cfg(unix)]
#[test]
fn write_paths_still_refuse_symlinks() {
    use cc_lb_auth_cli::keyring_store::{KeyringBackend, OidcSecretStore, StoredOidcSecrets};
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = TempDir::new().expect("tempdir");
    let cache_dir = dir.path().join("cache");
    std::fs::create_dir(&cache_dir).unwrap();
    std::fs::set_permissions(&cache_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let decoy = dir.path().join("decoy");
    write_private_file(&decoy, "decoy");

    // Token cache reads and writes refuse a symlinked cache file and leave the decoy alone.
    let key = "k8s-key";
    let cache_target = cc_lb_auth_cli::cache::cache_file_path(&cache_dir, key);
    symlink(&decoy, &cache_target).unwrap();
    let err = cc_lb_auth_cli::cache::read_cached_token_unlocked(&cache_dir, key)
        .expect_err("cache read through symlink must fail");
    assert!(err.to_string().contains("symlink"), "{err}");
    let record = cc_lb_auth_cli::cache::CachedTokenRecord {
        access_token: secrecy::SecretString::from("t".to_owned()),
        expires_at_unix_secs: 4_102_444_800,
        issued_at_unix_secs: 0,
        token_endpoint: "https://proxy.example.com/v1/oauth/token".to_owned(),
        oidc_session_generation: None,
    };
    let err = cc_lb_auth_cli::cache::write_cached_token_unlocked(&cache_dir, key, &record)
        .expect_err("cache write through symlink must fail");
    assert!(err.to_string().contains("symlink"), "{err}");
    std::fs::remove_file(&cache_target).unwrap();

    // A symlinked cache directory is refused.
    let linked_dir = dir.path().join("linked-cache");
    symlink(&cache_dir, &linked_dir).unwrap();
    let err = cc_lb_auth_cli::cache::ensure_secure_dir(&linked_dir)
        .expect_err("symlinked cache dir must fail");
    assert!(err.to_string().contains("symlink"), "{err}");

    // `file-0600` keyring: reads and deletes refuse a symlinked secret file; writes
    // atomically replace the link itself (rename never follows it), so the decoy is
    // never written.
    let store = OidcSecretStore::new("scope-k8s", KeyringBackend::File0600, &cache_dir);
    let secret_path = cache_dir.join("oidc-scope-k8s.secret.json");
    symlink(&decoy, &secret_path).unwrap();
    let err = store
        .load_oidc_secrets()
        .expect_err("symlinked secret read");
    assert!(err.to_string().contains("symlink"), "{err}");
    let err = store
        .clear_oidc_secrets()
        .expect_err("symlinked secret delete");
    assert!(err.to_string().contains("symlink"), "{err}");
    store
        .save_oidc_secrets(&StoredOidcSecrets {
            refresh_token: Some("r".to_owned()),
            id_token: None,
            session_generation: None,
        })
        .expect("secret write replaces the link");
    let meta = std::fs::symlink_metadata(&secret_path).unwrap();
    assert!(meta.is_file() && !meta.file_type().is_symlink());
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::read_to_string(&decoy).unwrap(), "decoy");
}
