use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use cc_lb_wif::{SubjectToken, SubjectTokenKind, SubjectTokenProvider, WifError};
use chrono::{DateTime, Utc};
use http::Method;
use ring::hmac;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use url::Url;
use zeroize::Zeroizing;

use crate::file_source::read_bounded_platform_file;
use crate::transport::LocalPlatformTransport;

const DEFAULT_IMDS_BASE: &str = "http://169.254.169.254";
const DEFAULT_ECS_BASE: &str = "http://169.254.170.2";
const IMDS_TOKEN_TTL_HEADER: &str = "x-aws-ec2-metadata-token-ttl-seconds";
const IMDS_TOKEN_HEADER: &str = "x-aws-ec2-metadata-token";
const DEFAULT_AWS_REGION: &str = "us-east-1";

/// Temporary or static AWS credentials used only to sign STS `GetCallerIdentity`.
#[derive(Clone)]
pub struct AwsCredentials {
    /// AWS Access Key ID.
    pub access_key_id: Zeroizing<String>,
    /// AWS Secret Access Key.
    pub secret_access_key: Zeroizing<String>,
    /// Optional AWS STS Session Token.
    pub session_token: Option<Zeroizing<String>>,
}

/// Stage 1 provider producing a SigV4-signed `GetCallerIdentity` assertion for AWS WIF.
///
/// Resolves credentials in standard AWS SDK order without ever falling back to IMDSv1:
/// 1. `AWS_ACCESS_KEY_ID` + `AWS_SECRET_ACCESS_KEY` (+ optional `AWS_SESSION_TOKEN`)
/// 2. ECS / Pod Identity (`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` or `FULL_URI`)
/// 3. EKS IRSA (`AWS_WEB_IDENTITY_TOKEN_FILE` + `AWS_ROLE_ARN`)
/// 4. EC2 **IMDSv2** (`PUT /latest/api/token`, fails closed if IMDSv2 token cannot be obtained)
#[derive(Clone, Debug)]
pub struct AwsStsSubjectProvider {
    audience: String,
    region: String,
    transport: Arc<LocalPlatformTransport>,
    imds_base_url: Url,
    ecs_base_url: Url,
}

#[derive(Deserialize)]
struct ContainerCredsPayload {
    #[serde(rename = "AccessKeyId")]
    access_key_id: String,
    #[serde(rename = "SecretAccessKey")]
    secret_access_key: String,
    #[serde(rename = "Token")]
    token: Option<String>,
}

impl AwsStsSubjectProvider {
    /// Creates a new AWS STS `GetCallerIdentity` Stage 1 provider.
    pub fn new(
        audience: impl Into<String>,
        region: Option<&str>,
        transport: Arc<LocalPlatformTransport>,
    ) -> Result<Self, WifError> {
        let audience = audience.into().trim().to_owned();
        if audience.is_empty() {
            return Err(WifError::Config(
                "aws_sts audience must be non-empty".to_owned(),
            ));
        }
        let resolved_region = region
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                std::env::var("AWS_REGION")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| {
                std::env::var("AWS_DEFAULT_REGION")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| DEFAULT_AWS_REGION.to_owned());
        if !resolved_region
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(WifError::Config(format!(
                "invalid AWS region `{resolved_region}`"
            )));
        }
        let imds_base_url = Url::parse(DEFAULT_IMDS_BASE)
            .map_err(|e| WifError::Config(format!("invalid default IMDS URL: {e}")))?;
        let ecs_base_url = Url::parse(DEFAULT_ECS_BASE)
            .map_err(|e| WifError::Config(format!("invalid default ECS URL: {e}")))?;
        Ok(Self {
            audience,
            region: resolved_region,
            transport,
            imds_base_url,
            ecs_base_url,
        })
    }

    /// Overrides the IMDSv2 base URL (for mock HTTP testing).
    pub fn with_imds_base_url(mut self, base_url: Url) -> Self {
        self.imds_base_url = base_url;
        self
    }

    /// Overrides the ECS/Pod Identity base URL (for mock HTTP testing).
    pub fn with_ecs_base_url(mut self, base_url: Url) -> Self {
        self.ecs_base_url = base_url;
        self
    }

    async fn resolve_credentials(&self) -> Result<AwsCredentials, WifError> {
        if let (Ok(ak), Ok(sk)) = (
            std::env::var("AWS_ACCESS_KEY_ID"),
            std::env::var("AWS_SECRET_ACCESS_KEY"),
        ) && !ak.trim().is_empty()
            && !sk.trim().is_empty()
        {
            let st = std::env::var("AWS_SESSION_TOKEN")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(Zeroizing::new);
            return Ok(AwsCredentials {
                access_key_id: Zeroizing::new(ak),
                secret_access_key: Zeroizing::new(sk),
                session_token: st,
            });
        }

        if let Ok(rel) = std::env::var("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI")
            && !rel.trim().is_empty()
        {
            return self.fetch_container_credentials_relative(&rel).await;
        }
        if let Ok(full) = std::env::var("AWS_CONTAINER_CREDENTIALS_FULL_URI")
            && !full.trim().is_empty()
        {
            return self.fetch_container_credentials_full(&full).await;
        }

        if let (Ok(token_file), Ok(role_arn)) = (
            std::env::var("AWS_WEB_IDENTITY_TOKEN_FILE"),
            std::env::var("AWS_ROLE_ARN"),
        ) && !token_file.trim().is_empty()
            && !role_arn.trim().is_empty()
        {
            return self.fetch_irsa_credentials(&token_file, &role_arn).await;
        }

        self.fetch_imdsv2_credentials().await
    }

    async fn fetch_container_credentials_relative(
        &self,
        relative_uri: &str,
    ) -> Result<AwsCredentials, WifError> {
        let joined = self
            .ecs_base_url
            .join(relative_uri)
            .map_err(|e| WifError::Stage1(format!("invalid ECS relative URI: {e}")))?;
        self.fetch_container_credentials_url(&joined).await
    }

    async fn fetch_container_credentials_full(
        &self,
        full_uri: &str,
    ) -> Result<AwsCredentials, WifError> {
        let url = Url::parse(full_uri)
            .map_err(|e| WifError::Stage1(format!("invalid ECS/Pod Identity URI: {e}")))?;
        self.fetch_container_credentials_url(&url).await
    }

    async fn fetch_container_credentials_url(&self, url: &Url) -> Result<AwsCredentials, WifError> {
        let mut headers = Vec::new();
        if let Ok(auth_file) = std::env::var("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE")
            && !auth_file.trim().is_empty()
        {
            let raw = read_bounded_platform_file(Path::new(&auth_file))?;
            let token = std::str::from_utf8(&raw)
                .map_err(|_| {
                    WifError::Stage1("ECS container auth token file is not valid UTF-8".to_owned())
                })?
                .trim()
                .to_owned();
            headers.push(("authorization".to_owned(), token));
        } else if let Ok(auth) = std::env::var("AWS_CONTAINER_AUTHORIZATION_TOKEN")
            && !auth.trim().is_empty()
        {
            headers.push(("authorization".to_owned(), auth));
        }

        let resp = self
            .transport
            .send(Method::GET, url, None, &headers, Vec::new(), None)
            .await?;
        if resp.status < 200 || resp.status >= 300 {
            return Err(WifError::Stage1(format!(
                "ECS/Pod Identity credentials endpoint returned HTTP {}",
                resp.status
            )));
        }
        parse_container_creds(&resp.body)
    }

    async fn fetch_irsa_credentials(
        &self,
        token_file: &str,
        role_arn: &str,
    ) -> Result<AwsCredentials, WifError> {
        let web_token_bytes = read_bounded_platform_file(Path::new(token_file))?;
        let web_token = Zeroizing::new(
            std::str::from_utf8(&web_token_bytes)
                .map_err(|_| {
                    WifError::Stage1("IRSA web identity token file is not valid UTF-8".to_owned())
                })?
                .trim()
                .to_owned(),
        );
        let session_name = std::env::var("AWS_ROLE_SESSION_NAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "cc-lb-wif".to_owned());
        let sts_url = Url::parse(&format!("https://sts.{}.amazonaws.com/", self.region))
            .map_err(|e| WifError::Config(format!("invalid STS URL: {e}")))?;
        let form = format!(
            "Action=AssumeRoleWithWebIdentity&RoleArn={}&RoleSessionName={}&Version=2011-06-15&WebIdentityToken={}",
            rfc3986_encode(role_arn.trim()),
            rfc3986_encode(session_name.trim()),
            rfc3986_encode(web_token.as_str()),
        );
        let resp = self
            .transport
            .send(
                Method::POST,
                &sts_url,
                Some("application/x-www-form-urlencoded"),
                &[],
                form.into_bytes(),
                None,
            )
            .await?;
        if resp.status < 200 || resp.status >= 300 {
            return Err(WifError::Stage1(format!(
                "AWS STS AssumeRoleWithWebIdentity returned HTTP {}",
                resp.status
            )));
        }
        let xml = std::str::from_utf8(&resp.body)
            .map_err(|_| WifError::Stage1("STS IRSA XML response is not valid UTF-8".to_owned()))?;
        let access_key_id = extract_xml_tag(xml, "AccessKeyId")?;
        let secret_access_key = extract_xml_tag(xml, "SecretAccessKey")?;
        let session_token = extract_xml_tag(xml, "SessionToken")?;
        Ok(AwsCredentials {
            access_key_id: Zeroizing::new(access_key_id),
            secret_access_key: Zeroizing::new(secret_access_key),
            session_token: Some(Zeroizing::new(session_token)),
        })
    }

    async fn fetch_imdsv2_credentials(&self) -> Result<AwsCredentials, WifError> {
        let mut token_url = self.imds_base_url.clone();
        token_url.set_path("/latest/api/token");
        let token_headers = vec![(IMDS_TOKEN_TTL_HEADER.to_owned(), "21600".to_owned())];
        let token_resp = self
            .transport
            .send(
                Method::PUT,
                &token_url,
                None,
                &token_headers,
                Vec::new(),
                None,
            )
            .await?;
        if token_resp.status < 200 || token_resp.status >= 300 {
            return Err(WifError::Stage1(format!(
                "EC2 IMDSv2 session token PUT rejected with HTTP {} (IMDSv1 fallback is forbidden)",
                token_resp.status
            )));
        }
        let imds_token = Zeroizing::new(
            std::str::from_utf8(&token_resp.body)
                .map_err(|_| WifError::Stage1("IMDSv2 token is not UTF-8".to_owned()))?
                .trim()
                .to_owned(),
        );
        if imds_token.is_empty() {
            return Err(WifError::Stage1(
                "EC2 IMDSv2 returned an empty session token".to_owned(),
            ));
        }

        let auth_header = vec![(IMDS_TOKEN_HEADER.to_owned(), imds_token.to_string())];
        let mut roles_url = self.imds_base_url.clone();
        roles_url.set_path("/latest/meta-data/iam/security-credentials/");
        let roles_resp = self
            .transport
            .send(
                Method::GET,
                &roles_url,
                None,
                &auth_header,
                Vec::new(),
                None,
            )
            .await?;
        if roles_resp.status < 200 || roles_resp.status >= 300 {
            return Err(WifError::Stage1(format!(
                "EC2 IMDSv2 IAM role listing returned HTTP {}",
                roles_resp.status
            )));
        }
        let role_name = std::str::from_utf8(&roles_resp.body)
            .map_err(|_| WifError::Stage1("IMDSv2 role list is not UTF-8".to_owned()))?
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .ok_or_else(|| WifError::Stage1("EC2 IMDSv2 returned no IAM role".to_owned()))?
            .to_owned();

        let mut creds_url = self.imds_base_url.clone();
        creds_url.set_path(&format!(
            "/latest/meta-data/iam/security-credentials/{role_name}"
        ));
        let creds_resp = self
            .transport
            .send(
                Method::GET,
                &creds_url,
                None,
                &auth_header,
                Vec::new(),
                None,
            )
            .await?;
        if creds_resp.status < 200 || creds_resp.status >= 300 {
            return Err(WifError::Stage1(format!(
                "EC2 IMDSv2 IAM role credentials returned HTTP {}",
                creds_resp.status
            )));
        }
        parse_container_creds(&creds_resp.body)
    }

    /// Signs an STS `GetCallerIdentity` request at `now` and serializes the percent-encoded
    /// Google STS `urn:ietf:params:aws:token-type:aws4_request` subject token envelope.
    pub fn build_signed_subject_token(
        &self,
        creds: &AwsCredentials,
        now: DateTime<Utc>,
    ) -> Result<Zeroizing<String>, WifError> {
        let host = format!("sts.{}.amazonaws.com", self.region);
        let url = format!("https://{host}/?Action=GetCallerIdentity&Version=2011-06-15");
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();

        let mut signed_headers = BTreeMap::new();
        signed_headers.insert("host", host.clone());
        signed_headers.insert("x-amz-date", amz_date.clone());
        signed_headers.insert("x-goog-cloud-target-resource", self.audience.clone());
        if let Some(st) = creds.session_token.as_ref() {
            signed_headers.insert("x-amz-security-token", st.to_string());
        }

        let canonical_headers: String = signed_headers
            .iter()
            .map(|(k, v)| format!("{k}:{}\n", v.trim()))
            .collect();
        let signed_headers_list: String =
            signed_headers.keys().copied().collect::<Vec<_>>().join(";");
        let payload_hash = sha256_hex(b"");
        let canonical_request = format!(
            "POST\n/\nAction=GetCallerIdentity&Version=2011-06-15\n{canonical_headers}\n{signed_headers_list}\n{payload_hash}"
        );
        let credential_scope = format!("{date_stamp}/{}/sts/aws4_request", self.region);
        let string_to_sign = format!(
            "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
            sha256_hex(canonical_request.as_bytes())
        );

        let k_secret = Zeroizing::new(format!("AWS4{}", creds.secret_access_key.as_str()));
        let k_date = hmac_sha256(k_secret.as_bytes(), date_stamp.as_bytes());
        let k_region = hmac_sha256(&k_date, self.region.as_bytes());
        let k_service = hmac_sha256(&k_region, b"sts");
        let k_signing = hmac_sha256(&k_service, b"aws4_request");
        let signature = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()).as_slice());

        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={}/{credential_scope}, SignedHeaders={signed_headers_list}, Signature={signature}",
            creds.access_key_id.as_str()
        );

        let mut header_entries = vec![
            json!({ "key": "authorization", "value": authorization }),
            json!({ "key": "host", "value": host }),
            json!({ "key": "x-amz-date", "value": amz_date }),
            json!({ "key": "x-goog-cloud-target-resource", "value": self.audience }),
        ];
        if let Some(st) = creds.session_token.as_ref() {
            header_entries.push(json!({ "key": "x-amz-security-token", "value": st.as_str() }));
        }

        let envelope = json!({
            "url": url,
            "method": "POST",
            "headers": header_entries,
        });
        let raw_json = Zeroizing::new(
            serde_json::to_string(&envelope).map_err(|e| WifError::Config(e.to_string()))?,
        );
        Ok(Zeroizing::new(rfc3986_encode(&raw_json)))
    }
}

#[async_trait]
impl SubjectTokenProvider for AwsStsSubjectProvider {
    async fn fetch_subject_token(&self) -> Result<SubjectToken, WifError> {
        let creds = self.resolve_credentials().await?;
        let token = self.build_signed_subject_token(&creds, Utc::now())?;
        Ok(SubjectToken {
            token,
            kind: SubjectTokenKind::AwsSigV4Json,
            expires_at_unix_secs: Some(Utc::now().timestamp().max(0) as u64 + 60),
        })
    }
}

fn parse_container_creds(body: &[u8]) -> Result<AwsCredentials, WifError> {
    let payload: ContainerCredsPayload = serde_json::from_slice(body)
        .map_err(|e| WifError::Stage1(format!("failed parsing AWS credential JSON: {e}")))?;
    if payload.access_key_id.trim().is_empty() || payload.secret_access_key.trim().is_empty() {
        return Err(WifError::Stage1(
            "AWS credential JSON missing AccessKeyId or SecretAccessKey".to_owned(),
        ));
    }
    Ok(AwsCredentials {
        access_key_id: Zeroizing::new(payload.access_key_id),
        secret_access_key: Zeroizing::new(payload.secret_access_key),
        session_token: payload.token.filter(|s| !s.is_empty()).map(Zeroizing::new),
    })
}

fn extract_xml_tag(xml: &str, tag: &str) -> Result<String, WifError> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml
        .find(&open)
        .ok_or_else(|| WifError::Stage1(format!("STS XML response missing <{tag}>")))?
        + open.len();
    let rest = &xml[start..];
    let end = rest
        .find(&close)
        .ok_or_else(|| WifError::Stage1(format!("STS XML response missing </{tag}>")))?;
    let val = rest[..end].trim();
    if val.is_empty() {
        return Err(WifError::Stage1(format!("STS XML <{tag}> is empty")));
    }
    Ok(val.to_owned())
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Zeroizing<Vec<u8>> {
    let signing_key = hmac::Key::new(hmac::HMAC_SHA256, key);
    Zeroizing::new(hmac::sign(&signing_key, data).as_ref().to_vec())
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex::encode(hasher.finalize())
}

fn rfc3986_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(*byte as char);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn sigv4_signing_is_deterministic_and_percent_encoded() {
        let provider = AwsStsSubjectProvider::new(
            "//iam.googleapis.com/projects/123/locations/global/workloadIdentityPools/p/providers/aws",
            Some("us-east-1"),
            Arc::new(LocalPlatformTransport::new()),
        )
        .unwrap();
        let creds = AwsCredentials {
            access_key_id: Zeroizing::new("AKIAIOSFODNN7EXAMPLE".to_owned()),
            secret_access_key: Zeroizing::new(
                "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".to_owned(),
            ),
            session_token: Some(Zeroizing::new("FwoGZXIvYXdzEXAMPLE".to_owned())),
        };
        let fixed = Utc.with_ymd_and_hms(2026, 12, 17, 10, 0, 0).unwrap();
        let encoded_a = provider.build_signed_subject_token(&creds, fixed).unwrap();
        let encoded_b = provider.build_signed_subject_token(&creds, fixed).unwrap();
        assert_eq!(encoded_a.as_str(), encoded_b.as_str());
        assert!(encoded_a.starts_with("%7B"));
        assert!(!encoded_a.contains(' '));
        let decoded = urlencoding_decode_test(encoded_a.as_str());
        let val: serde_json::Value = serde_json::from_str(&decoded).unwrap();
        assert_eq!(
            val["url"],
            "https://sts.us-east-1.amazonaws.com/?Action=GetCallerIdentity&Version=2011-06-15"
        );
        assert_eq!(val["method"], "POST");
        let hdrs = val["headers"].as_array().unwrap();
        assert!(hdrs.iter().any(|h| h["key"] == "x-amz-security-token"));
        assert!(
            hdrs.iter()
                .any(|h| h["key"] == "x-goog-cloud-target-resource")
        );
    }

    fn urlencoding_decode_test(input: &str) -> String {
        let bytes = input.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                let hex_str = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap();
                out.push(u8::from_str_radix(hex_str, 16).unwrap());
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }
}
