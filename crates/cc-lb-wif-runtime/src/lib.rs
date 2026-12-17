//! Runtime Stage 1 adapters and hardened HTTPS transports for Workload Identity Federation.
//!
//! Connects [`cc_lb_wif`]'s pure protocol core to OS/cloud runtime identity sources:
//! - Jailed local file reader (`rustix::fs` `O_NOFOLLOW | O_CLOEXEC` on Unix)
//! - In-cluster Kubernetes ServiceAccount `TokenRequest` API
//! - GCP / GKE Metadata server (`/identity` and `/token`)
//! - Shared `HardenedHttpsTransport` (implementing both `Stage2Transport` and `TokenTransport`)

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod file_source;
mod gcp_source;
mod k8s_source;
mod policy;
mod transport;

use std::sync::Arc;

use cc_lb_config::UpstreamWifConfig;
use cc_lb_credential_runtime::CredentialMinter;
use cc_lb_domain::{UpstreamKind, WifConfig, WifExchangeConfig, WifSubjectSource};
use cc_lb_wif::{Stage2Transport, SubjectTokenProvider, TwoStageWifMinter, WifError};

pub use file_source::{FileSubjectTokenProvider, read_jailed_file};
pub use gcp_source::{GcpMetadataMode, GcpMetadataSubjectProvider};
pub use k8s_source::K8sTokenRequestProvider;
pub use policy::{WifRuntimeError, ensure_source_allowed_by_config, validate_wif_base_url};
pub use transport::{HardenedHttpsTransport, LocalPlatformTransport};

/// Constructs a Stage 1 [`SubjectTokenProvider`] from `config`, gated by `runtime_cfg`.
pub fn create_subject_provider(
    config: &WifConfig,
    runtime_cfg: &UpstreamWifConfig,
    stage1_transport: Arc<LocalPlatformTransport>,
) -> Result<Arc<dyn SubjectTokenProvider>, WifRuntimeError> {
    config
        .validate_for_current_platform()
        .map_err(|e| WifRuntimeError::Config(e.to_string()))?;
    ensure_source_allowed_by_config(runtime_cfg, &config.subject_source)?;

    match &config.subject_source {
        WifSubjectSource::File { path } => {
            let provider =
                FileSubjectTokenProvider::new(path, runtime_cfg.allowed_file_roots.clone())?;
            Ok(Arc::new(provider))
        }
        WifSubjectSource::K8sTokenRequest {
            namespace,
            service_account,
            audience,
            expiration_seconds,
        } => Ok(Arc::new(K8sTokenRequestProvider::new(
            namespace,
            service_account,
            audience,
            *expiration_seconds,
            stage1_transport,
        ))),
        WifSubjectSource::GcpMetadata {
            service_account,
            audience,
        } => {
            let (mode, effective_sa, scopes) = match &config.exchange {
                WifExchangeConfig::GoogleDirectMetadata {
                    service_account: ex_sa,
                    scopes,
                    ..
                } => (
                    GcpMetadataMode::DirectAccessToken,
                    ex_sa.as_deref().or(service_account.as_deref()),
                    scopes.clone(),
                ),
                _ => (
                    GcpMetadataMode::IdentityJwt,
                    service_account.as_deref(),
                    Vec::new(),
                ),
            };
            let provider = GcpMetadataSubjectProvider::new(
                effective_sa,
                audience,
                scopes,
                mode,
                stage1_transport,
            )?;
            Ok(Arc::new(provider))
        }
        WifSubjectSource::AwsSts { .. }
        | WifSubjectSource::AzureImds { .. }
        | WifSubjectSource::SpiffeSocket { .. } => Err(WifRuntimeError::Config(
            "this Stage 1 source adapter is not yet enabled in this build".to_owned(),
        )),
    }
}

/// Constructs a complete two-stage [`TwoStageWifMinter`] for `kind` and `config`.
pub fn build_two_stage_minter(
    kind: UpstreamKind,
    config: &WifConfig,
    runtime_cfg: &UpstreamWifConfig,
    stage1_transport: Arc<LocalPlatformTransport>,
    stage2_transport: Arc<dyn Stage2Transport>,
) -> Result<TwoStageWifMinter, WifRuntimeError> {
    config
        .validate_for_kind(kind)
        .map_err(|e| WifRuntimeError::Config(e.to_string()))?;
    let subject_provider = create_subject_provider(config, runtime_cfg, stage1_transport)?;
    let minter = TwoStageWifMinter::new(kind, config.clone(), subject_provider, stage2_transport)?;
    Ok(minter)
}

/// Constructs a trait-object [`CredentialMinter`] ready for `CredentialRegistry`.
pub fn build_wif_minter(
    kind: UpstreamKind,
    config: &WifConfig,
    runtime_cfg: &UpstreamWifConfig,
    stage1_transport: Arc<LocalPlatformTransport>,
    stage2_transport: Arc<dyn Stage2Transport>,
) -> Result<Arc<dyn CredentialMinter>, WifRuntimeError> {
    Ok(Arc::new(build_two_stage_minter(
        kind,
        config,
        runtime_cfg,
        stage1_transport,
        stage2_transport,
    )?))
}

trait ValidatePlatformExt {
    fn validate_for_current_platform(&self) -> Result<(), WifError>;
}

impl ValidatePlatformExt for WifConfig {
    fn validate_for_current_platform(&self) -> Result<(), WifError> {
        if let WifExchangeConfig::GoogleDirectMetadata { .. } = &self.exchange
            && !matches!(self.subject_source, WifSubjectSource::GcpMetadata { .. })
        {
            return Err(WifError::Config(
                "google_direct_metadata requires gcp_metadata subject_source".to_owned(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use cc_lb_config::UpstreamWifConfig;
    use cc_lb_domain::{UpstreamKind, WifConfig, WifExchangeConfig, WifSubjectSource};
    use cc_lb_wif::{
        Stage2Request, Stage2Response, Stage2Transport, SubjectTokenKind, SubjectTokenProvider,
    };
    use http::{Method, Request, Response, StatusCode};
    use http_body_util::Full;
    use hyper::body::Incoming;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use tokio::net::TcpListener;
    use url::Url;

    use super::*;

    async fn spawn_http_test_server<F>(handler: F) -> (Url, tokio::task::JoinHandle<()>)
    where
        F: Fn(Request<Incoming>) -> Response<Full<bytes::Bytes>> + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral loopback port");
        let addr = listener.local_addr().expect("local addr");
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let h = Arc::clone(&handler);
                tokio::spawn(async move {
                    let io = TokioIo::new(stream);
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(
                            io,
                            service_fn(move |req| {
                                let h = Arc::clone(&h);
                                async move { Ok::<_, std::convert::Infallible>(h(req)) }
                            }),
                        )
                        .await;
                });
            }
        });
        let url = Url::parse(&format!("http://{addr}")).expect("mock URL parses");
        (url, task)
    }

    #[tokio::test]
    async fn file_provider_reads_jailed_token_and_rejects_escape_and_symlink() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("allowed");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let good_file = root.join("token");
        std::fs::write(&good_file, "header.payload.sig\n").unwrap();

        let outside_file = outside.join("secret");
        std::fs::write(&outside_file, "outside.jwt.token").unwrap();

        let provider = FileSubjectTokenProvider::new(&good_file, vec![root.clone()]).unwrap();
        let subject = provider.fetch_subject_token().await.expect("valid read");
        assert_eq!(subject.kind, SubjectTokenKind::Jwt);
        assert_eq!(subject.token.as_str(), "header.payload.sig");

        // Outside root rejected.
        let outside_provider =
            FileSubjectTokenProvider::new(&outside_file, vec![root.clone()]).unwrap();
        assert!(outside_provider.fetch_subject_token().await.is_err());

        // Oversized (> 64 KiB) rejected.
        let big_file = root.join("big");
        std::fs::write(&big_file, vec![b'a'; 65 * 1024]).unwrap();
        let big_provider = FileSubjectTokenProvider::new(&big_file, vec![root.clone()]).unwrap();
        assert!(big_provider.fetch_subject_token().await.is_err());

        // Symlinks escaping root (absolute or relative `..`) rejected on Unix;
        // Kubernetes projected-volume symlinks confined inside root succeed.
        #[cfg(unix)]
        {
            let link_path = root.join("escape-link");
            std::os::unix::fs::symlink(&outside_file, &link_path).unwrap();
            let link_provider =
                FileSubjectTokenProvider::new(&link_path, vec![root.clone()]).unwrap();
            assert!(link_provider.fetch_subject_token().await.is_err());

            let rel_escape = root.join("rel-escape-link");
            std::os::unix::fs::symlink("../outside/secret", &rel_escape).unwrap();
            let rel_provider =
                FileSubjectTokenProvider::new(&rel_escape, vec![root.clone()]).unwrap();
            assert!(rel_provider.fetch_subject_token().await.is_err());

            // Projected volume layout: ..2026_12_17/token <- ..data <- sa-token
            let versioned_dir = root.join("..2026_12_17");
            std::fs::create_dir(&versioned_dir).unwrap();
            std::fs::write(versioned_dir.join("token"), "k8s.projected.jwt\n").unwrap();
            std::os::unix::fs::symlink("..2026_12_17", root.join("..data")).unwrap();
            let proj_token = root.join("sa-token");
            std::os::unix::fs::symlink("..data/token", &proj_token).unwrap();

            let proj_provider = FileSubjectTokenProvider::new(&proj_token, vec![root]).unwrap();
            let proj_subject = proj_provider
                .fetch_subject_token()
                .await
                .expect("projected symlink inside root succeeds");
            assert_eq!(proj_subject.token.as_str(), "k8s.projected.jwt");

            let platform_bytes = crate::file_source::read_bounded_platform_file(&proj_token)
                .expect("platform projected token succeeds");
            assert_eq!(platform_bytes.as_slice(), b"k8s.projected.jwt\n");
        }
    }

    #[tokio::test]
    async fn gcp_metadata_fetches_identity_and_direct_access_token() {
        let (base_url, handle) = spawn_http_test_server(|req| {
            let flavor = req
                .headers()
                .get("metadata-flavor")
                .and_then(|v| v.to_str().ok());
            if flavor != Some("Google") {
                return Response::builder()
                    .status(StatusCode::FORBIDDEN)
                    .body(Full::new(bytes::Bytes::from_static(b"missing flavor")))
                    .unwrap();
            }
            if req.uri().path().ends_with("/identity") {
                return Response::builder()
                    .status(StatusCode::OK)
                    .body(Full::new(bytes::Bytes::from_static(b"eyJ.gcp.id")))
                    .unwrap();
            }
            Response::builder()
                .status(StatusCode::OK)
                .body(Full::new(bytes::Bytes::from_static(
                    br#"{"access_token":"ya29.direct","expires_in":1800,"token_type":"Bearer"}"#,
                )))
                .unwrap()
        })
        .await;

        let transport = Arc::new(LocalPlatformTransport::new());
        let jwt_provider = GcpMetadataSubjectProvider::new(
            None,
            "//iam.googleapis.com/projects/1/providers/p",
            Vec::new(),
            GcpMetadataMode::IdentityJwt,
            Arc::clone(&transport),
        )
        .unwrap()
        .with_base_url(base_url.clone());

        let token = jwt_provider.fetch_subject_token().await.expect("identity");
        assert_eq!(token.kind, SubjectTokenKind::Jwt);
        assert_eq!(token.token.as_str(), "eyJ.gcp.id");

        let direct_provider = GcpMetadataSubjectProvider::new(
            Some("sa@proj.iam.gserviceaccount.com"),
            "",
            vec!["https://www.googleapis.com/auth/cloud-platform".to_owned()],
            GcpMetadataMode::DirectAccessToken,
            transport,
        )
        .unwrap()
        .with_base_url(base_url);

        let direct = direct_provider.fetch_subject_token().await.expect("direct");
        assert_eq!(direct.kind, SubjectTokenKind::GcpAccessToken);
        assert_eq!(direct.token.as_str(), "ya29.direct");
        handle.abort();
    }

    #[tokio::test]
    async fn k8s_token_request_fetches_projected_jwt() {
        let temp = tempfile::tempdir().unwrap();
        let sa_token = temp.path().join("sa-token");
        std::fs::write(&sa_token, "k8s-caller-token").unwrap();

        let (base_url, handle) = spawn_http_test_server(|req| {
            let auth = req.headers().get("authorization").and_then(|v| v.to_str().ok());
            assert_eq!(auth, Some("Bearer k8s-caller-token"));
            assert_eq!(req.method(), Method::POST);
            assert_eq!(
                req.uri().path(),
                "/apis/authentication.k8s.io/v1/namespaces/prod/serviceaccounts/proxy/token"
            );
            Response::builder()
                .status(StatusCode::CREATED)
                .body(Full::new(bytes::Bytes::from_static(
                    br#"{"apiVersion":"authentication.k8s.io/v1","status":{"token":"minted.k8s.jwt"}}"#,
                )))
                .unwrap()
        })
        .await;

        let transport = Arc::new(LocalPlatformTransport::new());
        let provider = K8sTokenRequestProvider::new(
            "prod",
            "proxy",
            "https://api.anthropic.com",
            Some(900),
            transport,
        )
        .with_overrides(base_url, sa_token, None);

        let subject = provider.fetch_subject_token().await.expect("k8s token");
        assert_eq!(subject.token.as_str(), "minted.k8s.jwt");
        handle.abort();
    }

    #[tokio::test]
    async fn local_transport_rejects_redirects_and_non_local_http() {
        let (redirect_url, handle) = spawn_http_test_server(|_| {
            Response::builder()
                .status(StatusCode::FOUND)
                .header("location", "https://evil.example/")
                .body(Full::new(bytes::Bytes::new()))
                .unwrap()
        })
        .await;

        let transport = LocalPlatformTransport::new();
        let redirect_err = transport
            .send(Method::GET, &redirect_url, None, &[], Vec::new(), None)
            .await
            .expect_err("redirects rejected");
        assert!(redirect_err.to_string().contains("redirect"));

        let remote_http = Url::parse("http://example.com/token").unwrap();
        let remote_err = transport
            .send(Method::GET, &remote_http, None, &[], Vec::new(), None)
            .await
            .expect_err("remote http rejected");
        assert!(remote_err.to_string().contains("forbidden"));
        handle.abort();
    }

    #[tokio::test]
    async fn hardened_https_transport_rejects_non_https_and_unknown_hosts() {
        let transport = HardenedHttpsTransport::new();
        let bad_scheme = Url::parse("http://api.anthropic.com/v1/oauth/token").unwrap();
        let err = Stage2Transport::post(
            &transport,
            Stage2Request {
                url: bad_scheme,
                content_type: "application/json",
                headers: Vec::new(),
                body: Vec::new(),
            },
        )
        .await
        .expect_err("http rejected");
        assert_eq!(
            err,
            cc_lb_credential_runtime::TransportError::InvalidEndpoint
        );

        let unknown_host = Url::parse("https://evil.example.com/v1/oauth/token").unwrap();
        let err = Stage2Transport::post(
            &transport,
            Stage2Request {
                url: unknown_host,
                content_type: "application/json",
                headers: Vec::new(),
                body: Vec::new(),
            },
        )
        .await
        .expect_err("unknown host rejected");
        assert_eq!(
            err,
            cc_lb_credential_runtime::TransportError::InvalidEndpoint
        );
    }

    #[test]
    fn base_url_double_validation_and_policy_gates() {
        assert!(validate_wif_base_url(UpstreamKind::AnthropicApiKey, None, &[]).is_ok());
        assert!(
            validate_wif_base_url(
                UpstreamKind::AnthropicApiKey,
                Some(&Url::parse("https://api.anthropic.com").unwrap()),
                &[],
            )
            .is_ok()
        );
        assert!(
            validate_wif_base_url(
                UpstreamKind::AnthropicApiKey,
                Some(&Url::parse("https://attacker.example").unwrap()),
                &[],
            )
            .is_err()
        );
        // Plaintext HTTP rejected even if allowlisted when non-loopback
        assert!(
            validate_wif_base_url(
                UpstreamKind::AnthropicApiKey,
                Some(&Url::parse("http://custom.internal:8080").unwrap()),
                &["custom.internal".to_owned()],
            )
            .is_err()
        );
        // Allowlisted HTTPS and allowlisted loopback HTTP accepted
        assert!(
            validate_wif_base_url(
                UpstreamKind::AnthropicApiKey,
                Some(&Url::parse("https://proxy.corp.example").unwrap()),
                &["proxy.corp.example".to_owned()],
            )
            .is_ok()
        );
        assert!(
            validate_wif_base_url(
                UpstreamKind::AnthropicApiKey,
                Some(&Url::parse("http://127.0.0.1:9999").unwrap()),
                &["127.0.0.1".to_owned()],
            )
            .is_ok()
        );

        let cfg = UpstreamWifConfig::default();
        let wif = WifConfig {
            version: 1,
            subject_source: WifSubjectSource::File {
                path: "/var/run/secrets/token".to_owned(),
            },
            exchange: WifExchangeConfig::AnthropicRfc7523 {
                federation_rule_id: "fdrl_1".to_owned(),
                organization_id: "org_1".to_owned(),
                service_account_id: "svac_1".to_owned(),
                workspace_id: None,
                expected_audience: "https://api.anthropic.com".to_owned(),
            },
        };
        let t1 = Arc::new(LocalPlatformTransport::new());
        let t2: Arc<dyn Stage2Transport> = Arc::new(HardenedHttpsTransport::new());
        assert!(
            build_wif_minter(
                UpstreamKind::AnthropicApiKey,
                &wif,
                &cfg,
                t1.clone(),
                t2.clone()
            )
            .is_err()
        );

        let enabled_cfg = UpstreamWifConfig {
            enabled: true,
            allowed_file_roots: vec![PathBuf::from("/var/run/secrets")],
            ..UpstreamWifConfig::default()
        };
        assert!(
            build_wif_minter(UpstreamKind::AnthropicApiKey, &wif, &enabled_cfg, t1, t2).is_ok()
        );
        // Silence unused import warning for Stage2Response in test scope
        let _ = std::mem::size_of::<Stage2Response>();
    }
}
