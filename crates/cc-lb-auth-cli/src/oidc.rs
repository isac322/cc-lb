use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom as _, SystemRandom};
use secrecy::SecretString;
use serde::Deserialize;
use ureq::Agent;
use url::Url;

use crate::cache::{CachedTokenRecord, extract_jwt_exp_unix_secs};
use crate::config::{OidcProfileConfig, ProfileConfig, validate_endpoint_url};
use crate::http::{ProxyTokenExchange, format_oauth_error, get_json_bytes, post_form_bytes};
use crate::keyring_store::{OidcSecretStore, StoredOidcSecrets};
use crate::{AuthCliError, Result, unix_now_secs};

#[derive(Debug, Clone)]
pub struct ResolvedOidcMetadata {
    pub authorization_endpoint: Option<String>,
    pub token_endpoint: String,
    pub device_authorization_endpoint: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DiscoveryDocument {
    issuer: String,
    authorization_endpoint: Option<String>,
    token_endpoint: String,
    device_authorization_endpoint: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OidcTokenResponse {
    access_token: Option<String>,
    id_token: Option<String>,
    refresh_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeviceAuthorizationResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    verification_uri_complete: Option<String>,
    expires_in: Option<u64>,
    interval: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct DeviceTokenErrorBody {
    error: Option<String>,
    error_description: Option<String>,
}

pub fn build_token_cache_record(
    exchange: ProxyTokenExchange,
    now_secs: u64,
    profile: &ProfileConfig,
    oidc_session_generation: Option<String>,
) -> CachedTokenRecord {
    use secrecy::ExposeSecret;
    let jwt_exp = extract_jwt_exp_unix_secs(exchange.access_token.expose_secret());
    let server_exp = now_secs.saturating_add(exchange.expires_in);
    let expires_at_unix_secs = jwt_exp.map_or(server_exp, |exp| exp.min(server_exp));
    CachedTokenRecord {
        access_token: exchange.access_token,
        expires_at_unix_secs,
        issued_at_unix_secs: now_secs,
        token_endpoint: profile.token_endpoint.clone(),
        oidc_session_generation,
    }
}

pub fn generate_session_generation() -> Result<String> {
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| AuthCliError::Io("CSPRNG failure generating session generation".to_owned()))?;
    let mut hex = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(hex)
}

pub fn resolve_oidc_metadata(
    agent: &Agent,
    oidc: &OidcProfileConfig,
    allow_insecure_http: bool,
) -> Result<ResolvedOidcMetadata> {
    if let Some(token_ep) = &oidc.token_endpoint {
        return Ok(ResolvedOidcMetadata {
            authorization_endpoint: oidc.authorization_endpoint.clone(),
            token_endpoint: token_ep.clone(),
            device_authorization_endpoint: oidc.device_authorization_endpoint.clone(),
        });
    }

    let discovery_url = format!(
        "{}/.well-known/openid-configuration",
        oidc.issuer_url.trim_end_matches('/')
    );
    let (status, bytes) = get_json_bytes(agent, &discovery_url)?;
    if status != 200 {
        return Err(AuthCliError::Http(format!(
            "OIDC discovery failed with HTTP {status}"
        )));
    }
    let doc: DiscoveryDocument = serde_json::from_slice(&bytes)
        .map_err(|_| AuthCliError::Protocol("invalid OIDC discovery JSON".to_owned()))?;
    if doc.issuer.trim_end_matches('/') != oidc.issuer_url.trim_end_matches('/') {
        return Err(AuthCliError::Security(format!(
            "OIDC discovery issuer mismatch: expected '{}', got '{}'",
            oidc.issuer_url, doc.issuer
        )));
    }
    let token_endpoint = validate_endpoint_url(
        &doc.token_endpoint,
        "discovery.token_endpoint",
        allow_insecure_http,
    )?;
    let authorization_endpoint = match oidc
        .authorization_endpoint
        .as_deref()
        .or(doc.authorization_endpoint.as_deref())
    {
        Some(raw) => Some(validate_endpoint_url(
            raw,
            "discovery.authorization_endpoint",
            allow_insecure_http,
        )?),
        None => None,
    };
    let device_authorization_endpoint = match oidc
        .device_authorization_endpoint
        .as_deref()
        .or(doc.device_authorization_endpoint.as_deref())
    {
        Some(raw) => Some(validate_endpoint_url(
            raw,
            "discovery.device_authorization_endpoint",
            allow_insecure_http,
        )?),
        None => None,
    };

    Ok(ResolvedOidcMetadata {
        authorization_endpoint,
        token_endpoint,
        device_authorization_endpoint,
    })
}

pub fn generate_pkce_pair() -> Result<(String, String)> {
    let mut verifier_bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut verifier_bytes)
        .map_err(|_| AuthCliError::Io("CSPRNG failure generating PKCE verifier".to_owned()))?;
    let verifier = URL_SAFE_NO_PAD.encode(verifier_bytes);
    let challenge_digest = digest(&SHA256, verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(challenge_digest.as_ref());
    Ok((verifier, challenge))
}

pub fn generate_random_state() -> Result<String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| AuthCliError::Io("CSPRNG failure generating OAuth state".to_owned()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn parse_loopback_callback(request_line: &str, expected_state: &str) -> Result<String> {
    let mut tokens = request_line.split_whitespace();
    let method = tokens.next().unwrap_or_default();
    let path_and_query = tokens.next().unwrap_or_default();
    if method != "GET" {
        return Err(AuthCliError::Protocol(format!(
            "unexpected HTTP method '{method}' on loopback callback"
        )));
    }
    let parsed = Url::parse(&format!("http://127.0.0.1{path_and_query}"))
        .map_err(|_| AuthCliError::Protocol("malformed callback URL".to_owned()))?;

    let mut code: Option<String> = None;
    let mut state: Option<String> = None;
    let mut error: Option<String> = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            _ => {}
        }
    }

    if let Some(err) = error {
        return Err(AuthCliError::Protocol(format!(
            "OIDC authorization denied: {err}"
        )));
    }
    let got_state = state.ok_or_else(|| {
        AuthCliError::Security("OIDC callback missing required state parameter".to_owned())
    })?;
    if !constant_time_eq(got_state.as_bytes(), expected_state.as_bytes()) {
        return Err(AuthCliError::Security(
            "OIDC callback state mismatch (possible CSRF attempt)".to_owned(),
        ));
    }
    code.filter(|c| !c.trim().is_empty()).ok_or_else(|| {
        AuthCliError::Protocol("OIDC callback missing authorization code".to_owned())
    })
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn login_pkce(
    agent: &Agent,
    oidc: &OidcProfileConfig,
    allow_insecure_http: bool,
    no_browser: bool,
    stderr: &mut dyn std::io::Write,
) -> Result<StoredOidcSecrets> {
    let meta = resolve_oidc_metadata(agent, oidc, allow_insecure_http)?;
    let auth_ep = meta.authorization_endpoint.ok_or_else(|| {
        AuthCliError::Config("OIDC issuer has no authorization_endpoint".to_owned())
    })?;
    let listener = TcpListener::bind(("127.0.0.1", oidc.redirect_port))
        .map_err(|e| AuthCliError::Io(format!("bind PKCE loopback listener: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| AuthCliError::Io(format!("read loopback address: {e}")))?
        .port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");

    let (verifier, challenge) = generate_pkce_pair()?;
    let state = generate_random_state()?;
    let scope_str = oidc.scopes.join(" ");

    let mut auth_url = Url::parse(&auth_ep)
        .map_err(|e| AuthCliError::Config(format!("invalid authorization_endpoint: {e}")))?;
    {
        let mut q = auth_url.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &oidc.client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("scope", &scope_str)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        if let Some(aud) = &oidc.audience {
            q.append_pair("audience", aud);
        }
    }

    writeln!(
        stderr,
        "Open this URL in your browser to authenticate:\n  {auth_url}"
    )
    .map_err(|e| AuthCliError::Io(format!("write login URL: {e}")))?;
    if !no_browser && std::env::var("CC_LB_AUTH_NO_BROWSER").as_deref() != Ok("1") {
        try_open_browser(auth_url.as_str());
    }

    let (mut stream, _) = listener
        .accept()
        .map_err(|e| AuthCliError::Io(format!("accept PKCE callback: {e}")))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(
        stream
            .try_clone()
            .map_err(|e| AuthCliError::Io(format!("clone callback stream: {e}")))?,
    );
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .map_err(|e| AuthCliError::Io(format!("read callback request: {e}")))?;

    let code = match parse_loopback_callback(&request_line, &state) {
        Ok(c) => {
            let body = "<html><body><h1>Callback received</h1><p>Return to your terminal to verify login status. You may close this tab.</p></body></html>";
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.flush();
            c
        }
        Err(err) => {
            let body = "Authentication rejected due to invalid state or callback parameters.";
            let _ = write!(
                stream,
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.flush();
            return Err(err);
        }
    };

    let form = [
        ("grant_type", "authorization_code"),
        ("client_id", oidc.client_id.as_str()),
        ("code", code.as_str()),
        ("redirect_uri", redirect_uri.as_str()),
        ("code_verifier", verifier.as_str()),
    ];
    let (status, bytes) = post_form_bytes(agent, &meta.token_endpoint, &form)?;
    if status != 200 {
        return Err(AuthCliError::Http(format_oauth_error(
            "OIDC code exchange",
            status,
            &bytes,
        )));
    }
    parse_oidc_token_secrets(&bytes, oidc.use_access_token_assertion)
}

pub(crate) fn compute_initial_device_interval(interval: Option<u64>) -> u64 {
    interval.unwrap_or(5).max(1)
}

pub(crate) fn advance_device_interval_slow_down(current: u64) -> u64 {
    current.saturating_add(5)
}

pub(crate) fn next_poll_fits_deadline(
    now_secs: u64,
    poll_interval_secs: u64,
    deadline: u64,
) -> bool {
    now_secs.saturating_add(poll_interval_secs) < deadline
}

pub fn login_device_code(
    agent: &Agent,
    oidc: &OidcProfileConfig,
    allow_insecure_http: bool,
    stderr: &mut dyn std::io::Write,
) -> Result<StoredOidcSecrets> {
    let meta = resolve_oidc_metadata(agent, oidc, allow_insecure_http)?;
    let device_ep = meta.device_authorization_endpoint.ok_or_else(|| {
        AuthCliError::Config(
            "OIDC issuer does not advertise device_authorization_endpoint".to_owned(),
        )
    })?;

    let scope_str = oidc.scopes.join(" ");
    let mut form: Vec<(&str, &str)> = vec![
        ("client_id", oidc.client_id.as_str()),
        ("scope", scope_str.as_str()),
    ];
    if let Some(aud) = &oidc.audience {
        form.push(("audience", aud.as_str()));
    }
    let (status, bytes) = post_form_bytes(agent, &device_ep, &form)?;
    if status != 200 {
        return Err(AuthCliError::Http(format_oauth_error(
            "OIDC device authorization",
            status,
            &bytes,
        )));
    }
    let device: DeviceAuthorizationResponse = serde_json::from_slice(&bytes)
        .map_err(|_| AuthCliError::Protocol("invalid device authorization JSON".to_owned()))?;

    writeln!(
        stderr,
        "Visit {} and enter code: {}",
        device
            .verification_uri_complete
            .as_deref()
            .unwrap_or(&device.verification_uri),
        device.user_code
    )
    .map_err(|e| AuthCliError::Io(format!("write device prompt: {e}")))?;

    poll_device_token_with_clock(
        unix_now_secs,
        std::thread::sleep,
        || {
            let token_form = [
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", device.device_code.as_str()),
                ("client_id", oidc.client_id.as_str()),
            ];
            post_form_bytes(agent, &meta.token_endpoint, &token_form)
        },
        device.interval,
        device.expires_in,
        oidc.use_access_token_assertion,
    )
}

fn poll_device_token_with_clock<N, S, P>(
    mut now_fn: N,
    mut sleep_fn: S,
    mut post_poll: P,
    initial_interval: Option<u64>,
    expires_in: Option<u64>,
    use_access_token_assertion: bool,
) -> Result<StoredOidcSecrets>
where
    N: FnMut() -> Result<u64>,
    S: FnMut(Duration),
    P: FnMut() -> Result<(u16, Vec<u8>)>,
{
    let start = now_fn()?;
    let deadline = start.saturating_add(expires_in.unwrap_or(600).min(1800));
    let mut poll_interval = compute_initial_device_interval(initial_interval);

    loop {
        if !next_poll_fits_deadline(now_fn()?, poll_interval, deadline) {
            return Err(AuthCliError::Http("OIDC device code expired".to_owned()));
        }
        sleep_fn(Duration::from_secs(poll_interval));
        if now_fn()? >= deadline {
            return Err(AuthCliError::Http("OIDC device code expired".to_owned()));
        }
        let (st, body) = post_poll()?;
        if st == 200 {
            return parse_oidc_token_secrets(&body, use_access_token_assertion);
        }
        let err_body: DeviceTokenErrorBody =
            serde_json::from_slice(&body).unwrap_or(DeviceTokenErrorBody {
                error: None,
                error_description: None,
            });
        match err_body.error.as_deref() {
            Some("authorization_pending") => continue,
            Some("slow_down") => {
                poll_interval = advance_device_interval_slow_down(poll_interval);
                continue;
            }
            Some(code) => {
                return Err(AuthCliError::Http(format!(
                    "device token polling failed: {code} ({})",
                    err_body.error_description.unwrap_or_default()
                )));
            }
            None => {
                return Err(AuthCliError::Http(format!(
                    "device token polling failed with HTTP {st}"
                )));
            }
        }
    }
}

pub fn refresh_oidc_assertion(
    agent: &Agent,
    oidc: &OidcProfileConfig,
    allow_insecure_http: bool,
    refresh_leeway_secs: u64,
    store: &OidcSecretStore,
) -> Result<SecretString> {
    let loaded = store.load_oidc_secrets()?;
    let (tok, _) = refresh_oidc_assertion_with_loaded(
        agent,
        oidc,
        allow_insecure_http,
        refresh_leeway_secs,
        store,
        loaded,
    )?;
    Ok(tok)
}

pub fn refresh_oidc_assertion_with_loaded(
    agent: &Agent,
    oidc: &OidcProfileConfig,
    allow_insecure_http: bool,
    refresh_leeway_secs: u64,
    store: &OidcSecretStore,
    loaded: Option<StoredOidcSecrets>,
) -> Result<(SecretString, Option<String>)> {
    let secrets = loaded.ok_or_else(|| {
        AuthCliError::Config("no OIDC session stored; run `cc-lb-auth login` first".to_owned())
    })?;
    let now = unix_now_secs()?;
    if let Some(existing_id_token) = secrets.id_token.as_deref()
        && let Some(exp) = extract_jwt_exp_unix_secs(existing_id_token)
        && now.saturating_add(refresh_leeway_secs) < exp
    {
        return Ok((
            SecretString::from(existing_id_token.to_owned()),
            secrets.session_generation,
        ));
    }

    if let Some(refresh_token) = secrets.refresh_token.as_deref() {
        let meta = resolve_oidc_metadata(agent, oidc, allow_insecure_http)?;
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", oidc.client_id.as_str()),
        ];
        let (status, bytes) = post_form_bytes(agent, &meta.token_endpoint, &form)?;
        if status != 200 {
            return Err(AuthCliError::Http(format_oauth_error(
                "OIDC refresh",
                status,
                &bytes,
            )));
        }
        let refreshed = parse_oidc_refresh_response(&bytes, oidc.use_access_token_assertion)?;
        let session_generation = secrets.session_generation.clone();
        let updated = StoredOidcSecrets {
            refresh_token: refreshed
                .refresh_token
                .or_else(|| secrets.refresh_token.clone()),
            id_token: refreshed
                .id_token
                .clone()
                .or_else(|| secrets.id_token.clone()),
            session_generation: session_generation.clone(),
        };
        // Persist rotated refresh_token before checking whether an assertion is usable.
        store.save_oidc_secrets(&updated)?;
        return select_usable_refreshed_assertion(
            refreshed.id_token,
            secrets.id_token,
            session_generation,
            now_fn_secs(),
        );
    }

    if let Some(id_token) = secrets.id_token {
        return Ok((SecretString::from(id_token), secrets.session_generation));
    }
    Err(AuthCliError::Config(
        "stored OIDC session has neither refresh_token nor id_token; re-run `cc-lb-auth login`"
            .to_owned(),
    ))
}

fn now_fn_secs() -> u64 {
    unix_now_secs().unwrap_or(u64::MAX)
}

fn parse_oidc_refresh_response(
    bytes: &[u8],
    use_access_token_assertion: bool,
) -> Result<StoredOidcSecrets> {
    let parsed: OidcTokenResponse = serde_json::from_slice(bytes)
        .map_err(|_| AuthCliError::Protocol("invalid OIDC token JSON response".to_owned()))?;
    let assertion = if use_access_token_assertion {
        parsed.id_token.or(parsed.access_token)
    } else {
        parsed.id_token
    };
    Ok(StoredOidcSecrets {
        refresh_token: parsed.refresh_token,
        id_token: assertion,
        session_generation: None,
    })
}

fn select_usable_refreshed_assertion(
    refreshed_assertion: Option<String>,
    cached_id_token: Option<String>,
    session_generation: Option<String>,
    now: u64,
) -> Result<(SecretString, Option<String>)> {
    if let Some(id_tok) = refreshed_assertion {
        return Ok((SecretString::from(id_tok), session_generation));
    }
    if let Some(existing_id_tok) = cached_id_token
        && extract_jwt_exp_unix_secs(&existing_id_tok).is_none_or(|exp| now < exp)
    {
        return Ok((SecretString::from(existing_id_tok), session_generation));
    }
    Err(AuthCliError::Protocol(
        "OIDC refresh response omitted id_token".to_owned(),
    ))
}

fn parse_oidc_token_secrets(
    bytes: &[u8],
    use_access_token_assertion: bool,
) -> Result<StoredOidcSecrets> {
    let parsed = parse_oidc_refresh_response(bytes, use_access_token_assertion)?;
    if parsed.refresh_token.is_none() && parsed.id_token.is_none() {
        return Err(AuthCliError::Protocol(
            "OIDC token response contained neither refresh_token nor usable id_token".to_owned(),
        ));
    }
    Ok(parsed)
}

fn try_open_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    #[cfg(target_os = "windows")]
    if url.starts_with("https://") || url.starts_with("http://") {
        let _ = std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_flow_interval_honors_minimum_and_unbounded_slow_down() {
        assert_eq!(compute_initial_device_interval(None), 5);
        assert_eq!(compute_initial_device_interval(Some(0)), 1);
        assert_eq!(compute_initial_device_interval(Some(45)), 45);
        assert_eq!(advance_device_interval_slow_down(60), 65);
        assert_eq!(advance_device_interval_slow_down(65), 70);
        assert!(next_poll_fits_deadline(100, 14, 115));
        assert!(!next_poll_fits_deadline(100, 15, 115));
        assert!(!next_poll_fits_deadline(101, 15, 115));
    }

    #[test]
    fn poll_device_token_with_clock_enforces_deadline_before_sleep_and_request() {
        // 1. Pre-sleep boundary: start=100, expires_in=10 (deadline=110), interval=10 -> 100+10 < 110 is false, 0 HTTP polls.
        let mut sleeps = Vec::new();
        let mut http_calls = 0usize;
        let err = poll_device_token_with_clock(
            || Ok(100),
            |d| sleeps.push(d.as_secs()),
            || {
                http_calls += 1;
                Ok((200, br#"{"id_token":"tok"}"#.to_vec()))
            },
            Some(10),
            Some(10),
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("expired"));
        assert!(sleeps.is_empty());
        assert_eq!(http_calls, 0);

        // 2. Waking at/past deadline skips HTTP request even if pre-sleep check passed.
        let mut ticks = [100_u64, 100, 110].into_iter();
        let mut woken_http_calls = 0usize;
        let wake_err = poll_device_token_with_clock(
            || Ok(ticks.next().unwrap_or(110)),
            |_| {},
            || {
                woken_http_calls += 1;
                Ok((200, br#"{"id_token":"tok"}"#.to_vec()))
            },
            Some(5),
            Some(10),
            false,
        )
        .unwrap_err();
        assert!(wake_err.to_string().contains("expired"));
        assert_eq!(woken_http_calls, 0);

        // 3. Unbounded slow_down adds +5s repeatedly before succeeding.
        let now = std::cell::Cell::new(1_000_u64);
        let mut delays = Vec::new();
        let mut attempt = 0usize;
        let res = poll_device_token_with_clock(
            || Ok(now.get()),
            |d| {
                delays.push(d.as_secs());
                now.set(now.get().saturating_add(d.as_secs()));
            },
            || {
                attempt += 1;
                match attempt {
                    1 | 2 => Ok((400, br#"{"error":"slow_down"}"#.to_vec())),
                    _ => Ok((200, br#"{"refresh_token":"rt","id_token":"idt"}"#.to_vec())),
                }
            },
            Some(60),
            Some(600),
            false,
        )
        .unwrap();
        assert_eq!(delays, vec![60, 65, 70]);
        assert_eq!(res.id_token.as_deref(), Some("idt"));
    }

    #[test]
    fn parse_oidc_secrets_does_not_treat_opaque_access_token_as_id_token_unless_opted_in() {
        let json = br#"{"refresh_token":"rt-1","access_token":"opaque-at"}"#;
        let default_mode = parse_oidc_token_secrets(json, false).unwrap();
        assert_eq!(default_mode.refresh_token.as_deref(), Some("rt-1"));
        assert_eq!(default_mode.id_token, None);

        let opt_in = parse_oidc_token_secrets(json, true).unwrap();
        assert_eq!(opt_in.id_token.as_deref(), Some("opaque-at"));
    }

    #[test]
    fn refresh_merges_omitted_id_token_response_with_valid_cached_id_token() {
        // Provider rotates refresh_token and omits id_token in response (e.g., inside leeway).
        let json = br#"{"refresh_token":"rt-rotated","access_token":"opaque-at"}"#;
        let parsed = parse_oidc_refresh_response(json, false).unwrap();
        assert_eq!(parsed.refresh_token.as_deref(), Some("rt-rotated"));
        assert_eq!(parsed.id_token, None);

        // Merge with an unexpired cached id_token (exp=2000, now=1500) succeeds.
        use base64::Engine as _;
        let hdr = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"{}");
        let pay = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"exp":2000}"#);
        let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b"sig");
        let cached_jwt = format!("{hdr}.{pay}.{sig}");
        let (tok, _) = select_usable_refreshed_assertion(
            parsed.id_token,
            Some(cached_jwt.clone()),
            Some("gen-1".to_owned()),
            1500,
        )
        .unwrap();
        use secrecy::ExposeSecret as _;
        assert_eq!(tok.expose_secret(), cached_jwt);

        // Expired cached id_token (exp=2000, now=2000) is rejected.
        let expired_err =
            select_usable_refreshed_assertion(None, Some(cached_jwt), None, 2000).unwrap_err();
        assert!(expired_err.to_string().contains("omitted id_token"));
    }
}
