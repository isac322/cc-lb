use std::net::SocketAddr;

use crate::multi_replica_http::{HttpResponse, request};

pub fn issue_key(admin: SocketAddr) -> Result<String, String> {
    let response = request(
        admin,
        "POST",
        "/admin/v1/principals/stress-principal/keys",
        &[
            ("Authorization", "Bearer stress-admin"),
            ("Content-Type", "application/json"),
        ],
        r#"{"label":"stress-wave"}"#,
    )?;
    if response.status != 201 {
        return Err(format!("issue managed key returned {}", response.status));
    }
    json_field(&response.body, "plaintext_key")
}

pub fn install_upstream_key(
    admin: SocketAddr,
    token: &str,
    created: &HttpResponse,
    key: &str,
    fake_port: u16,
) -> Result<String, String> {
    let id = json_field(&created.body, "id")?;
    let etag = created
        .etag
        .as_deref()
        .ok_or_else(|| "upstream create response has no ETag".to_owned())?;
    let authorization = format!("Bearer {token}");
    let installed = request(
        admin,
        "PUT",
        &format!("/admin/v1/upstreams/{id}/api-key"),
        &[
            ("Authorization", &authorization),
            ("Content-Type", "application/json"),
            ("If-Match", etag),
        ],
        &serde_json::json!({
            "api_key_value": key,
            "base_url": format!("http://127.0.0.1:{fake_port}"),
        })
        .to_string(),
    )?;
    if installed.status != 200 {
        return Err(format!(
            "install upstream API key returned {}",
            installed.status
        ));
    }
    Ok(id)
}

pub fn json_field(body: &str, field: &str) -> Result<String, String> {
    serde_json::from_str::<serde_json::Value>(body)
        .map_err(|error| error.to_string())?
        .get(field)
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing JSON field {field}"))
}
