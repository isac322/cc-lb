use std::path::PathBuf;

use async_trait::async_trait;
use cc_lb_wif::{
    MAX_WIF_TOKEN_BYTES, SubjectToken, SubjectTokenKind, SubjectTokenProvider, WifError,
};
use zeroize::Zeroizing;

/// Stage 1 provider querying the SPIFFE Workload API (`FetchJWTSVID`) over a Unix Domain Socket.
#[derive(Clone, Debug)]
pub struct SpiffeSocketSubjectProvider {
    socket_path: PathBuf,
    audience: Vec<String>,
    spiffe_id: Option<String>,
}

impl SpiffeSocketSubjectProvider {
    /// Creates a new SPIFFE Workload API Stage 1 provider.
    ///
    /// Resolves socket path from explicit `socket_override` or `SPIFFE_ENDPOINT_SOCKET`
    /// (stripping a `unix://` scheme prefix when present).
    pub fn new(
        socket_override: Option<&PathBuf>,
        audience: Vec<String>,
        spiffe_id: Option<String>,
    ) -> Result<Self, WifError> {
        let non_empty_aud: Vec<String> = audience
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if non_empty_aud.is_empty() {
            return Err(WifError::Config(
                "spiffe_socket audience must contain at least one entry".to_owned(),
            ));
        }

        let socket_path = match socket_override {
            Some(path) => path.clone(),
            None => {
                let raw = std::env::var("SPIFFE_ENDPOINT_SOCKET").map_err(|_| {
                    WifError::Config(
                        "SPIFFE socket path missing: set [upstream_wif.spiffe_socket_path] or SPIFFE_ENDPOINT_SOCKET"
                            .to_owned(),
                    )
                })?;
                let trimmed = raw.trim();
                let stripped = trimmed.strip_prefix("unix://").unwrap_or(trimmed);
                if stripped.is_empty() {
                    return Err(WifError::Config(
                        "SPIFFE_ENDPOINT_SOCKET is empty".to_owned(),
                    ));
                }
                PathBuf::from(stripped)
            }
        };

        Ok(Self {
            socket_path,
            audience: non_empty_aud,
            spiffe_id: spiffe_id.filter(|s| !s.trim().is_empty()),
        })
    }
}

#[cfg(unix)]
#[async_trait]
impl SubjectTokenProvider for SpiffeSocketSubjectProvider {
    async fn fetch_subject_token(&self) -> Result<SubjectToken, WifError> {
        fetch_spiffe_jwt_unix(&self.socket_path, &self.audience, self.spiffe_id.as_deref()).await
    }
}

#[cfg(not(unix))]
#[async_trait]
impl SubjectTokenProvider for SpiffeSocketSubjectProvider {
    async fn fetch_subject_token(&self) -> Result<SubjectToken, WifError> {
        Err(WifError::Config(
            "spiffe_socket Unix Domain Socket Workload API is supported only on Unix hosts"
                .to_owned(),
        ))
    }
}

#[cfg(unix)]
const DEFAULT_SPIFFE_EXCHANGE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(unix)]
struct AbortOnDrop(tokio::task::JoinHandle<()>);

#[cfg(unix)]
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(unix)]
async fn fetch_spiffe_jwt_unix(
    socket_path: &std::path::Path,
    audience: &[String],
    spiffe_id: Option<&str>,
) -> Result<SubjectToken, WifError> {
    fetch_spiffe_jwt_unix_with_timeout(
        socket_path,
        audience,
        spiffe_id,
        DEFAULT_SPIFFE_EXCHANGE_TIMEOUT,
    )
    .await
}

#[cfg(unix)]
pub(crate) async fn fetch_spiffe_jwt_unix_with_timeout(
    socket_path: &std::path::Path,
    audience: &[String],
    spiffe_id: Option<&str>,
    timeout_duration: std::time::Duration,
) -> Result<SubjectToken, WifError> {
    tokio::time::timeout(timeout_duration, async move {
        use bytes::{BufMut, Bytes, BytesMut};
        use http::{Method, Request};
        use tokio::net::UnixStream;

        let stream = UnixStream::connect(socket_path).await.map_err(|e| {
            WifError::Stage1(format!(
                "failed connecting to SPIFFE workload socket `{}`: {e}",
                socket_path.display()
            ))
        })?;
        let (mut sender, connection) = h2::client::handshake(stream)
            .await
            .map_err(|e| WifError::Stage1(format!("SPIFFE HTTP/2 handshake failed: {e}")))?;

        let _conn_guard = AbortOnDrop(tokio::spawn(async move {
            let _ = connection.await;
        }));

        let proto_req = encode_jwt_svid_request(audience, spiffe_id)?;
        let frame_len = u32::try_from(proto_req.len())
            .map_err(|_| WifError::Stage1("SPIFFE request payload exceeds u32".to_owned()))?;
        let mut framed = BytesMut::with_capacity(5 + proto_req.len());
        framed.put_u8(0);
        framed.put_u32(frame_len);
        framed.extend_from_slice(&proto_req);

        let request = Request::builder()
            .method(Method::POST)
            .uri("http://localhost/SpiffeWorkloadAPI/FetchJWTSVID")
            .header("content-type", "application/grpc")
            .header("te", "trailers")
            .header("workload.spiffe.io", "true")
            .body(())
            .map_err(|e| WifError::Stage1(format!("failed building SPIFFE gRPC request: {e}")))?;

        let (response_fut, mut send_stream) = sender
            .send_request(request, false)
            .map_err(|e| WifError::Stage1(format!("SPIFFE gRPC send_request failed: {e}")))?;
        send_stream
            .send_data(framed.freeze(), true)
            .map_err(|e| WifError::Stage1(format!("SPIFFE gRPC send_data failed: {e}")))?;

        let response = response_fut
            .await
            .map_err(|e| WifError::Stage1(format!("SPIFFE FetchJWTSVID response failed: {e}")))?;
        let status = response.status();
        let mut grpc_status = response
            .headers()
            .get("grpc-status")
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);
        let mut grpc_message = response
            .headers()
            .get("grpc-message")
            .and_then(|v| v.to_str().ok())
            .map(ToOwned::to_owned);

        let mut body = response.into_body();
        let mut raw_bytes = BytesMut::new();
        while let Some(chunk_res) = body.data().await {
            let chunk: Bytes = chunk_res
                .map_err(|e| WifError::Stage1(format!("SPIFFE gRPC body read failed: {e}")))?;
            if raw_bytes.len().saturating_add(chunk.len()) > MAX_WIF_TOKEN_BYTES + 16 {
                return Err(WifError::Stage1(
                    "SPIFFE FetchJWTSVID response exceeded 64 KiB cap".to_owned(),
                ));
            }
            raw_bytes.extend_from_slice(&chunk);
            let _ = body.flow_control().release_capacity(chunk.len());
        }
        if let Ok(Some(trailers)) = body.trailers().await {
            if let Some(s) = trailers.get("grpc-status").and_then(|v| v.to_str().ok()) {
                grpc_status = Some(s.to_owned());
            }
            if let Some(m) = trailers.get("grpc-message").and_then(|v| v.to_str().ok()) {
                grpc_message = Some(m.to_owned());
            }
        }

        if !status.is_success() {
            return Err(WifError::Stage1(format!(
                "SPIFFE Workload API returned HTTP {}",
                status.as_u16()
            )));
        }
        if let Some(code) = grpc_status.as_deref()
            && code != "0"
        {
            return Err(WifError::Stage1(format!(
                "SPIFFE FetchJWTSVID gRPC error code {code}: {}",
                grpc_message.unwrap_or_default()
            )));
        }

        let token = decode_first_jwt_svid(&raw_bytes)?;
        Ok(SubjectToken {
            token,
            kind: SubjectTokenKind::Jwt,
            expires_at_unix_secs: None,
        })
    })
    .await
    .map_err(|_| WifError::Stage1("SPIFFE FetchJWTSVID exchange timed out".to_owned()))?
}

fn encode_varint(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn encode_ld_string(field_number: u64, text: &str, out: &mut Vec<u8>) {
    encode_varint((field_number << 3) | 2, out);
    encode_varint(text.len() as u64, out);
    out.extend_from_slice(text.as_bytes());
}

fn encode_jwt_svid_request(
    audience: &[String],
    spiffe_id: Option<&str>,
) -> Result<Vec<u8>, WifError> {
    let mut buf = Vec::new();
    for aud in audience {
        encode_ld_string(1, aud, &mut buf);
    }
    if let Some(id) = spiffe_id {
        encode_ld_string(2, id, &mut buf);
    }
    if buf.len() > MAX_WIF_TOKEN_BYTES {
        return Err(WifError::Config(
            "SPIFFE FetchJWTSVID request exceeds size limit".to_owned(),
        ));
    }
    Ok(buf)
}

fn read_varint(bytes: &[u8], pos: &mut usize) -> Result<u64, WifError> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *bytes
            .get(*pos)
            .ok_or_else(|| WifError::Stage1("truncated protobuf varint".to_owned()))?;
        *pos += 1;
        result |= u64::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 64 {
            return Err(WifError::Stage1("overflowed protobuf varint".to_owned()));
        }
    }
}

fn skip_proto_field(wire_type: u64, bytes: &[u8], pos: &mut usize) -> Result<(), WifError> {
    match wire_type {
        0 => {
            read_varint(bytes, pos)?;
            Ok(())
        }
        1 => {
            *pos = pos
                .checked_add(8)
                .filter(|&p| p <= bytes.len())
                .ok_or_else(|| WifError::Stage1("truncated fixed64 protobuf field".to_owned()))?;
            Ok(())
        }
        2 => {
            let len = read_varint(bytes, pos)? as usize;
            *pos = pos
                .checked_add(len)
                .filter(|&p| p <= bytes.len())
                .ok_or_else(|| WifError::Stage1("truncated bytes protobuf field".to_owned()))?;
            Ok(())
        }
        5 => {
            *pos = pos
                .checked_add(4)
                .filter(|&p| p <= bytes.len())
                .ok_or_else(|| WifError::Stage1("truncated fixed32 protobuf field".to_owned()))?;
            Ok(())
        }
        _ => Err(WifError::Stage1(format!(
            "unsupported protobuf wire type {wire_type}"
        ))),
    }
}

fn decode_first_jwt_svid(grpc_frame: &[u8]) -> Result<Zeroizing<String>, WifError> {
    if grpc_frame.len() < 5 {
        return Err(WifError::Stage1(
            "SPIFFE gRPC response frame truncated".to_owned(),
        ));
    }
    if grpc_frame[0] != 0 {
        return Err(WifError::Stage1(
            "compressed SPIFFE gRPC responses are not supported".to_owned(),
        ));
    }
    let msg_len =
        u32::from_be_bytes([grpc_frame[1], grpc_frame[2], grpc_frame[3], grpc_frame[4]]) as usize;
    let frame_end = 5usize
        .checked_add(msg_len)
        .ok_or_else(|| WifError::Stage1("SPIFFE frame length overflow".to_owned()))?;
    let payload = grpc_frame
        .get(5..frame_end)
        .ok_or_else(|| WifError::Stage1("SPIFFE gRPC frame length exceeds body".to_owned()))?;

    let mut pos = 0usize;
    while pos < payload.len() {
        let tag = read_varint(payload, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        if field_num == 1 && wire_type == 2 {
            let svid_len = read_varint(payload, &mut pos)? as usize;
            let svid_end = pos
                .checked_add(svid_len)
                .ok_or_else(|| WifError::Stage1("SPIFFE frame length overflow".to_owned()))?;
            let svid_msg = payload
                .get(pos..svid_end)
                .ok_or_else(|| WifError::Stage1("truncated JWTSVID message".to_owned()))?;
            pos = svid_end;
            if let Some(token) = parse_jwt_svid_message(svid_msg)? {
                return Ok(token);
            }
        } else {
            skip_proto_field(wire_type, payload, &mut pos)?;
        }
    }
    Err(WifError::Stage1(
        "SPIFFE FetchJWTSVID response contained no SVID".to_owned(),
    ))
}

fn parse_jwt_svid_message(bytes: &[u8]) -> Result<Option<Zeroizing<String>>, WifError> {
    let mut pos = 0usize;
    while pos < bytes.len() {
        let tag = read_varint(bytes, &mut pos)?;
        let field_num = tag >> 3;
        let wire_type = tag & 0x07;
        if field_num == 2 && wire_type == 2 {
            let len = read_varint(bytes, &mut pos)? as usize;
            let token_end = pos
                .checked_add(len)
                .ok_or_else(|| WifError::Stage1("SPIFFE frame length overflow".to_owned()))?;
            let token_bytes = bytes
                .get(pos..token_end)
                .ok_or_else(|| WifError::Stage1("truncated JWT SVID string".to_owned()))?;
            let token_str = std::str::from_utf8(token_bytes)
                .map_err(|_| WifError::Stage1("SPIFFE JWT SVID is not valid UTF-8".to_owned()))?
                .trim()
                .to_owned();
            if token_str.is_empty() {
                return Err(WifError::Stage1(
                    "SPIFFE JWT SVID returned empty token".to_owned(),
                ));
            }
            return Ok(Some(Zeroizing::new(token_str)));
        }
        skip_proto_field(wire_type, bytes, &mut pos)?;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protobuf_roundtrip_extracts_jwt_svid() {
        let req = encode_jwt_svid_request(&["aud-1".to_owned()], Some("spiffe://td/wl")).unwrap();
        assert!(!req.is_empty());

        let mut svid_inner = Vec::new();
        encode_ld_string(1, "spiffe://td/wl", &mut svid_inner);
        encode_ld_string(2, "eyJhbGciOiJFUzI1NiJ9.e30.c2ln", &mut svid_inner);
        let mut resp = Vec::new();
        encode_varint((1 << 3) | 2, &mut resp);
        encode_varint(svid_inner.len() as u64, &mut resp);
        resp.extend_from_slice(&svid_inner);

        let mut frame = vec![0u8];
        frame.extend_from_slice(&(resp.len() as u32).to_be_bytes());
        frame.extend_from_slice(&resp);

        let token = decode_first_jwt_svid(&frame).unwrap();
        assert_eq!(token.as_str(), "eyJhbGciOiJFUzI1NiJ9.e30.c2ln");
    }
}
