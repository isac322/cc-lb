//! Runtime Stage 1 adapters and hardened HTTPS transports for Workload Identity Federation.
//!
//! Connects [`cc_lb_wif`]'s pure protocol core to OS/cloud runtime identity sources:
//! - Jailed local file reader (`rustix::fs` `O_NOFOLLOW | O_CLOEXEC` on Unix)
//! - In-cluster Kubernetes ServiceAccount `TokenRequest` API
//! - GCP / GKE Metadata server (`/identity` and `/token`)
//! - Shared `HardenedHttpsTransport` (implementing both `Stage2Transport` and `TokenTransport`)

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod aws_source;
mod azure_source;
mod file_source;
mod gcp_source;
mod k8s_source;
mod policy;
mod spiffe_source;
mod transport;

use std::path::PathBuf;
use std::sync::Arc;

use cc_lb_config::{UpstreamWifConfig, UpstreamWifIdentityConfig, UpstreamWifIdentityKind};
use cc_lb_credential_runtime::CredentialMinter;
use cc_lb_domain::{
    UpstreamKind, WifConfig, WifExchangeConfig, WifSubjectSource, google_or_exact_audience_matches,
};
use cc_lb_wif::{Stage2Transport, SubjectTokenProvider, TwoStageWifMinter};

pub use aws_source::{AwsCredentials, AwsStsSubjectProvider};
pub use azure_source::AzureImdsSubjectProvider;
pub use file_source::{FileSubjectTokenProvider, read_jailed_file};
pub use gcp_source::{
    GcpMetadataMode, GcpMetadataSubjectProvider, fetch_gcp_metadata_project_id,
    fetch_gcp_metadata_project_id_from_base,
};
pub use k8s_source::K8sTokenRequestProvider;
pub use policy::{
    IssuerReachability, WifRuntimeError, classify_issuer_reachability,
    ensure_source_allowed_by_config, identity_kind_for_subject_source, identity_kind_restriction,
    target_provider_for_upstream_kind, validate_wif_base_url,
};
pub use spiffe_source::SpiffeSocketSubjectProvider;
pub use transport::{HardenedHttpsTransport, LocalPlatformTransport};

/// Resolved runtime WIF configuration after looking up any deployment `identity_id`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedWifConfig {
    /// Concrete Stage 1 subject source.
    pub subject_source: WifSubjectSource,
    /// Normalized inline [`WifConfig`] (`subject_source: Some(...)`) ready for `TwoStageWifMinter`.
    pub effective_config: WifConfig,
    /// Effective SPIFFE Unix socket path override (identity override -> deployment global override).
    pub spiffe_socket_override: Option<PathBuf>,
    /// Deployment identity ID when resolved from `[[upstream_wif.identities]]`.
    pub identity_id: Option<String>,
}

/// Resolves a persisted [`WifConfig`] (either `identity_id` or legacy inline `subject_source`)
/// against deployment `[upstream_wif]` policy and `kind`.
pub fn resolve_wif_config(
    kind: UpstreamKind,
    config: &WifConfig,
    runtime_cfg: &UpstreamWifConfig,
) -> Result<ResolvedWifConfig, WifRuntimeError> {
    if !runtime_cfg.enabled {
        return Err(WifRuntimeError::Disabled(
            "upstream_wif.enabled must be true in deployment config".to_owned(),
        ));
    }
    config
        .validate_for_kind(kind)
        .map_err(|e| WifRuntimeError::Config(e.to_string()))?;

    let (subject_source, spiffe_socket_override, identity_id) = match (
        config.identity_id.as_deref(),
        config.subject_source.as_ref(),
    ) {
        (Some(id), None) => {
            let identity = runtime_cfg
                .identities
                .iter()
                .find(|entry| entry.id == id)
                .ok_or_else(|| {
                    WifRuntimeError::Config(format!(
                        "unknown WIF identity_id `{id}` in [upstream_wif.identities]"
                    ))
                })?;

            let target_provider = target_provider_for_upstream_kind(kind).ok_or_else(|| {
                WifRuntimeError::Config(format!(
                    "upstream kind `{}` does not support WIF",
                    kind.as_str()
                ))
            })?;
            if !identity.kind.supports_target_provider(target_provider) {
                return Err(WifRuntimeError::Config(format!(
                    "WIF identity `{id}` (kind `{}`) does not support provider `{}`",
                    identity.kind.as_str(),
                    target_provider.as_str()
                )));
            }
            if !identity.allowed_providers.is_empty()
                && !identity.allowed_providers.contains(&target_provider)
            {
                return Err(WifRuntimeError::Config(format!(
                    "WIF identity `{id}` is restricted and does not allow provider `{}`",
                    target_provider.as_str()
                )));
            }
            if matches!(
                config.exchange,
                WifExchangeConfig::GoogleDirectMetadata { .. }
            ) && identity.kind != UpstreamWifIdentityKind::GcpMetadata
            {
                return Err(WifRuntimeError::Config(
                    "google_direct_metadata requires a gcp_metadata identity".to_owned(),
                ));
            }
            if identity.kind == UpstreamWifIdentityKind::AwsSts
                && !matches!(config.exchange, WifExchangeConfig::GoogleSts { .. })
            {
                return Err(WifRuntimeError::Config(
                    "aws_sts identity is only supported with google_sts exchange".to_owned(),
                ));
            }

            let derived_audience = derive_identity_stage1_audience(config, identity)?;
            let src = synthesize_subject_source(identity, &derived_audience)?;
            let spiffe_override = identity
                .socket_path
                .clone()
                .or_else(|| runtime_cfg.spiffe_socket_path.clone());
            (src, spiffe_override, Some(id.to_owned()))
        }
        (None, Some(src)) => {
            if matches!(
                config.exchange,
                WifExchangeConfig::GoogleDirectMetadata { .. }
            ) && !matches!(src, WifSubjectSource::GcpMetadata { .. })
            {
                return Err(WifRuntimeError::Config(
                    "google_direct_metadata requires gcp_metadata subject_source".to_owned(),
                ));
            }
            (src.clone(), runtime_cfg.spiffe_socket_path.clone(), None)
        }
        _ => {
            return Err(WifRuntimeError::Config(
                "must specify either identity_id or subject_source".to_owned(),
            ));
        }
    };

    ensure_source_allowed_by_config(runtime_cfg, &subject_source)?;
    let effective_config = WifConfig::inline(subject_source.clone(), config.exchange.clone());
    effective_config
        .validate_for_kind(kind)
        .map_err(|e| WifRuntimeError::Config(e.to_string()))?;

    Ok(ResolvedWifConfig {
        subject_source,
        effective_config,
        spiffe_socket_override,
        identity_id,
    })
}

fn derive_identity_stage1_audience(
    config: &WifConfig,
    identity: &UpstreamWifIdentityConfig,
) -> Result<String, WifRuntimeError> {
    if matches!(
        config.exchange,
        WifExchangeConfig::GoogleDirectMetadata { .. }
    ) {
        return Ok(String::new());
    }
    let expected = config
        .exchange
        .expected_audience()
        .ok_or_else(|| WifRuntimeError::Config("exchange has no expected_audience".to_owned()))?;
    let requested = config.audience_override.as_deref().unwrap_or(expected);
    if let Some(fixed) = identity.fixed_audience.as_deref() {
        if !google_or_exact_audience_matches(fixed, expected, &config.exchange) {
            return Err(WifRuntimeError::Config(format!(
                "identity `{}` has fixed_audience `{fixed}` which does not match exchange expected_audience `{expected}`",
                identity.id
            )));
        }
        if let Some(override_aud) = config.audience_override.as_deref()
            && !google_or_exact_audience_matches(override_aud, fixed, &config.exchange)
        {
            return Err(WifRuntimeError::Config(format!(
                "audience_override `{override_aud}` does not match identity `{}` fixed_audience `{fixed}`",
                identity.id
            )));
        }
        return Ok(fixed.to_owned());
    }
    Ok(requested.to_owned())
}

fn synthesize_subject_source(
    identity: &UpstreamWifIdentityConfig,
    audience: &str,
) -> Result<WifSubjectSource, WifRuntimeError> {
    match identity.kind {
        UpstreamWifIdentityKind::File => {
            let path = identity.path.as_ref().ok_or_else(|| {
                WifRuntimeError::Config(format!("identity `{}` missing file path", identity.id))
            })?;
            Ok(WifSubjectSource::File {
                path: path.display().to_string(),
            })
        }
        UpstreamWifIdentityKind::K8sTokenRequest => {
            let namespace = identity.namespace.clone().ok_or_else(|| {
                WifRuntimeError::Config(format!("identity `{}` missing namespace", identity.id))
            })?;
            let service_account = identity.service_account.clone().ok_or_else(|| {
                WifRuntimeError::Config(format!(
                    "identity `{}` missing service_account",
                    identity.id
                ))
            })?;
            Ok(WifSubjectSource::K8sTokenRequest {
                namespace,
                service_account,
                audience: audience.to_owned(),
                expiration_seconds: identity.expiration_seconds,
            })
        }
        UpstreamWifIdentityKind::GcpMetadata => Ok(WifSubjectSource::GcpMetadata {
            service_account: identity.service_account.clone(),
            audience: audience.to_owned(),
        }),
        UpstreamWifIdentityKind::AwsSts => Ok(WifSubjectSource::AwsSts {
            audience: audience.to_owned(),
            region: identity.region.clone(),
        }),
        UpstreamWifIdentityKind::AzureImds => Ok(WifSubjectSource::AzureImds {
            resource: audience.to_owned(),
            client_id: identity.client_id.clone(),
            object_id: identity.object_id.clone(),
            msi_res_id: identity.msi_res_id.clone(),
        }),
        UpstreamWifIdentityKind::SpiffeSocket => Ok(WifSubjectSource::SpiffeSocket {
            audience: vec![audience.to_owned()],
            spiffe_id: identity.spiffe_id.clone(),
        }),
    }
}

/// Builds a Stage 1 [`SubjectTokenProvider`] directly for inspecting a deployment identity's live claims.
///
/// For `gcp_metadata` in `IdentityJwt` inspection mode, requests `/identity?audience=...&format=full`
/// so standard claims (`sub`, `email`, `google.compute_engine.project_id`) are returned cleanly.
pub fn build_identity_probe_provider(
    identity: &UpstreamWifIdentityConfig,
    runtime_cfg: &UpstreamWifConfig,
    probe_audience: &str,
    stage1_transport: Arc<LocalPlatformTransport>,
) -> Result<Arc<dyn SubjectTokenProvider>, WifRuntimeError> {
    let eff_aud = identity.fixed_audience.as_deref().unwrap_or(probe_audience);
    let source = synthesize_subject_source(identity, eff_aud)?;
    ensure_source_allowed_by_config(runtime_cfg, &source)?;
    let spiffe_override = identity
        .socket_path
        .as_ref()
        .or(runtime_cfg.spiffe_socket_path.as_ref());
    build_subject_provider_from_source(
        &source,
        None,
        runtime_cfg,
        spiffe_override,
        stage1_transport,
    )
}

fn build_subject_provider_from_source(
    source: &WifSubjectSource,
    direct_exchange: Option<&WifExchangeConfig>,
    runtime_cfg: &UpstreamWifConfig,
    spiffe_socket_override: Option<&PathBuf>,
    stage1_transport: Arc<LocalPlatformTransport>,
) -> Result<Arc<dyn SubjectTokenProvider>, WifRuntimeError> {
    match source {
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
            let (mode, effective_sa, scopes) = match direct_exchange {
                Some(WifExchangeConfig::GoogleDirectMetadata {
                    service_account: ex_sa,
                    scopes,
                    ..
                }) => (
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
        WifSubjectSource::AwsSts { audience, region } => {
            let provider =
                AwsStsSubjectProvider::new(audience, region.as_deref(), stage1_transport)?;
            Ok(Arc::new(provider))
        }
        WifSubjectSource::AzureImds {
            resource,
            client_id,
            object_id,
            msi_res_id,
        } => {
            let provider = AzureImdsSubjectProvider::new(
                resource,
                client_id.clone(),
                object_id.clone(),
                msi_res_id.clone(),
                stage1_transport,
            )?;
            Ok(Arc::new(provider))
        }
        WifSubjectSource::SpiffeSocket {
            audience,
            spiffe_id,
        } => {
            let provider = SpiffeSocketSubjectProvider::new(
                spiffe_socket_override,
                audience.clone(),
                spiffe_id.clone(),
            )?;
            Ok(Arc::new(provider))
        }
    }
}

/// Constructs a Stage 1 [`SubjectTokenProvider`] from `config`, gated by `runtime_cfg`.
pub fn create_subject_provider(
    kind: UpstreamKind,
    config: &WifConfig,
    runtime_cfg: &UpstreamWifConfig,
    stage1_transport: Arc<LocalPlatformTransport>,
) -> Result<Arc<dyn SubjectTokenProvider>, WifRuntimeError> {
    let resolved = resolve_wif_config(kind, config, runtime_cfg)?;
    build_subject_provider_from_source(
        &resolved.subject_source,
        Some(&resolved.effective_config.exchange),
        runtime_cfg,
        resolved.spiffe_socket_override.as_ref(),
        stage1_transport,
    )
}

/// Constructs a complete two-stage [`TwoStageWifMinter`] for `kind` and `config`.
pub fn build_two_stage_minter(
    kind: UpstreamKind,
    config: &WifConfig,
    runtime_cfg: &UpstreamWifConfig,
    stage1_transport: Arc<LocalPlatformTransport>,
    stage2_transport: Arc<dyn Stage2Transport>,
) -> Result<TwoStageWifMinter, WifRuntimeError> {
    let resolved = resolve_wif_config(kind, config, runtime_cfg)?;
    let subject_provider = build_subject_provider_from_source(
        &resolved.subject_source,
        Some(&resolved.effective_config.exchange),
        runtime_cfg,
        resolved.spiffe_socket_override.as_ref(),
        stage1_transport,
    )?;
    let minter = TwoStageWifMinter::new(
        kind,
        resolved.effective_config,
        subject_provider,
        stage2_transport,
    )?;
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use bytes::Bytes;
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

        // Outside root rejected without leaking filesystem paths.
        let outside_provider =
            FileSubjectTokenProvider::new(&outside_file, vec![root.clone()]).unwrap();
        let outside_err = outside_provider
            .fetch_subject_token()
            .await
            .expect_err("outside root must fail")
            .to_string();
        assert!(
            !outside_err.contains(&temp.path().display().to_string()),
            "{outside_err}"
        );
        assert!(!outside_err.contains("secret"), "{outside_err}");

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
            let link_err = link_provider
                .fetch_subject_token()
                .await
                .expect_err("escaping symlink must fail")
                .to_string();
            assert!(
                !link_err.contains(&temp.path().display().to_string()),
                "{link_err}"
            );

            let missing_socket = root.join("missing-spire.sock");
            let spire_provider = SpiffeSocketSubjectProvider::new(
                Some(&missing_socket),
                vec!["aud-1".to_owned()],
                None,
            )
            .unwrap();
            let spire_err = spire_provider
                .fetch_subject_token()
                .await
                .expect_err("missing socket must fail")
                .to_string();
            assert!(!spire_err.contains("missing-spire.sock"), "{spire_err}");
            assert!(
                !spire_err.contains(&temp.path().display().to_string()),
                "{spire_err}"
            );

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
    async fn gcp_metadata_rejection_is_not_a_terminal_exchange_failure() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let requests = Arc::new(AtomicUsize::new(0));
        let (base_url, handle) = spawn_http_test_server({
            let requests = Arc::clone(&requests);
            move |req| {
                assert!(req.uri().path().ends_with("/token"));
                if requests.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Response::builder()
                        .status(StatusCode::FORBIDDEN)
                        .body(Full::new(Bytes::from_static(
                            br#"{"error":"unauthorized_client"}"#,
                        )))
                        .unwrap();
                }
                Response::new(Full::new(Bytes::from_static(
                    br#"{"access_token":"metadata-token","expires_in":1800,"token_type":"Bearer"}"#,
                )))
            }
        })
        .await;
        let provider = GcpMetadataSubjectProvider::new(
            None,
            "",
            vec![],
            GcpMetadataMode::DirectAccessToken,
            Arc::new(LocalPlatformTransport::new()),
        )
        .unwrap()
        .with_base_url(base_url);
        let config = WifConfig::inline(
            WifSubjectSource::GcpMetadata {
                service_account: None,
                audience: String::new(),
            },
            WifExchangeConfig::GoogleDirectMetadata {
                service_account: None,
                quota_project_id: None,
                scopes: vec![],
            },
        );
        let minter = TwoStageWifMinter::new(
            UpstreamKind::VertexCredential,
            config,
            Arc::new(provider),
            Arc::new(HardenedHttpsTransport::new()),
        )
        .expect("direct metadata minter");

        let failure = minter
            .mint_wif()
            .await
            .expect_err("metadata rejected request");
        assert_eq!(failure.terminal_reason(), None);
        let minted = minter.mint_wif().await.expect("metadata recovered");
        assert_eq!(minted.secret.as_str(), "metadata-token");
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        handle.abort();
    }

    #[tokio::test]
    async fn gcp_metadata_project_id_fetches_and_validates() {
        let (ok_url, ok_handle) = spawn_http_test_server(|req| {
            assert_eq!(req.method(), Method::GET);
            assert_eq!(
                req.headers()
                    .get("metadata-flavor")
                    .and_then(|v| v.to_str().ok()),
                Some("Google")
            );
            assert_eq!(req.uri().path(), "/computeMetadata/v1/project/project-id");
            Response::builder()
                .status(StatusCode::OK)
                .body(Full::new(bytes::Bytes::from_static(b"runbear-local\n")))
                .unwrap()
        })
        .await;

        let transport = LocalPlatformTransport::new();
        assert_eq!(
            fetch_gcp_metadata_project_id_from_base(&transport, &ok_url)
                .await
                .as_deref(),
            Some("runbear-local")
        );
        ok_handle.abort();

        let (err_url, err_handle) = spawn_http_test_server(|_| {
            Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Full::new(bytes::Bytes::from_static(b"not found")))
                .unwrap()
        })
        .await;
        assert_eq!(
            fetch_gcp_metadata_project_id_from_base(&transport, &err_url).await,
            None
        );
        err_handle.abort();

        let (bad_url, bad_handle) = spawn_http_test_server(|_| {
            Response::builder()
                .status(StatusCode::OK)
                .body(Full::new(bytes::Bytes::from_static(b"<html>error</html>")))
                .unwrap()
        })
        .await;
        assert_eq!(
            fetch_gcp_metadata_project_id_from_base(&transport, &bad_url).await,
            None
        );
        bad_handle.abort();

        let (space_url, space_handle) = spawn_http_test_server(|_| {
            Response::builder()
                .status(StatusCode::OK)
                .body(Full::new(bytes::Bytes::from_static(b"bad project")))
                .unwrap()
        })
        .await;
        assert_eq!(
            fetch_gcp_metadata_project_id_from_base(&transport, &space_url).await,
            None
        );
        space_handle.abort();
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
                "/api/v1/namespaces/prod/serviceaccounts/proxy/token"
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
        let wif = WifConfig::inline(
            WifSubjectSource::File {
                path: "/var/run/secrets/token".to_owned(),
            },
            WifExchangeConfig::AnthropicRfc7523 {
                federation_rule_id: "fdrl_1".to_owned(),
                organization_id: "org_1".to_owned(),
                service_account_id: "svac_1".to_owned(),
                workspace_id: None,
                expected_audience: "https://api.anthropic.com".to_owned(),
            },
        );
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

    #[tokio::test]
    async fn aws_imdsv2_succeeds_and_never_falls_back_to_imdsv1() {
        let saw_imds_v1_fallback = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&saw_imds_v1_fallback);
        let (base_url, handle) = spawn_http_test_server(move |req| {
            let path = req.uri().path();
            if req.method() == Method::PUT && path == "/latest/api/token" {
                return Response::builder()
                    .status(StatusCode::OK)
                    .body(Full::new(Bytes::from_static(b"v2-session-tok")))
                    .unwrap();
            }
            if req.headers().get("x-aws-ec2-metadata-token").and_then(|v| v.to_str().ok())
                != Some("v2-session-tok")
            {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                return Response::builder()
                    .status(StatusCode::UNAUTHORIZED)
                    .body(Full::new(Bytes::new()))
                    .unwrap();
            }
            if path == "/latest/meta-data/iam/security-credentials/" {
                return Response::builder()
                    .status(StatusCode::OK)
                    .body(Full::new(Bytes::from_static(b"cc-lb-role")))
                    .unwrap();
            }
            Response::builder()
                .status(StatusCode::OK)
                .body(Full::new(Bytes::from_static(
                    br#"{"AccessKeyId":"AKIATEST","SecretAccessKey":"secret-key","Token":"sess-tok"}"#,
                )))
                .unwrap()
        })
        .await;

        let provider = AwsStsSubjectProvider::new(
            "//iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/p/providers/a",
            Some("us-east-1"),
            Arc::new(LocalPlatformTransport::new()),
        )
        .unwrap()
        .with_imds_base_url(base_url);
        let subject = provider.fetch_subject_token().await.unwrap();
        assert_eq!(subject.kind, SubjectTokenKind::AwsSigV4Json);
        assert!(!saw_imds_v1_fallback.load(std::sync::atomic::Ordering::SeqCst));
        handle.abort();

        // IMDSv2 PUT rejected -> must error immediately without calling GET security-credentials
        let saw_get_after_put_fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag2 = Arc::clone(&saw_get_after_put_fail);
        let (fail_url, fail_handle) = spawn_http_test_server(move |req| {
            if req.method() == Method::GET {
                flag2.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            Response::builder()
                .status(StatusCode::FORBIDDEN)
                .body(Full::new(Bytes::new()))
                .unwrap()
        })
        .await;
        let fail_provider = AwsStsSubjectProvider::new(
            "//iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/p/providers/a",
            Some("us-east-1"),
            Arc::new(LocalPlatformTransport::new()),
        )
        .unwrap()
        .with_imds_base_url(fail_url);
        assert!(fail_provider.fetch_subject_token().await.is_err());
        assert!(!saw_get_after_put_fail.load(std::sync::atomic::Ordering::SeqCst));
        fail_handle.abort();
    }

    #[tokio::test]
    async fn azure_imds_requires_metadata_header_and_parses_jwt() {
        let (base_url, handle) = spawn_http_test_server(|req| {
            let hdr = req.headers().get("metadata").and_then(|v| v.to_str().ok());
            let query = req.uri().query().unwrap_or_default();
            if hdr != Some("true") || !query.contains("resource=api%3A%2F%2FAzureADTokenExchange") {
                return Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .body(Full::new(Bytes::new()))
                    .unwrap();
            }
            Response::builder()
                .status(StatusCode::OK)
                .body(Full::new(Bytes::from_static(
                    br#"{"access_token":"header.azure.sig","expires_on":"1800000000"}"#,
                )))
                .unwrap()
        })
        .await;

        let provider = AzureImdsSubjectProvider::new(
            "api://AzureADTokenExchange",
            Some("client-123".to_owned()),
            None,
            None,
            Arc::new(LocalPlatformTransport::new()),
        )
        .unwrap()
        .with_base_url(base_url);
        let subject = provider.fetch_subject_token().await.unwrap();
        assert_eq!(subject.kind, SubjectTokenKind::Jwt);
        assert_eq!(subject.token.as_str(), "header.azure.sig");
        assert_eq!(subject.expires_at_unix_secs, Some(1_800_000_000));
        handle.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn spiffe_socket_fetches_jwt_svid_over_h2_unix_socket() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("agent.sock");
        let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();

        let server_task = tokio::spawn(async move {
            if let Ok((stream, _)) = listener.accept().await {
                let mut conn = h2::server::handshake(stream).await.unwrap();
                while let Some(Ok((mut req, mut respond))) = conn.accept().await {
                    assert_eq!(req.uri().path(), "/SpiffeWorkloadAPI/FetchJWTSVID");
                    assert_eq!(
                        req.headers()
                            .get("workload.spiffe.io")
                            .and_then(|v| v.to_str().ok()),
                        Some("true")
                    );
                    while let Some(Ok(_)) = req.body_mut().data().await {}
                    let mut svid = Vec::new();
                    svid.extend_from_slice(&[0x0a, 12]);
                    svid.extend_from_slice(b"spiffe://t/w");
                    svid.extend_from_slice(&[0x12, 16]);
                    svid.extend_from_slice(b"hdr.spiffe.proof");
                    let mut payload = Vec::new();
                    payload.push(0x0a);
                    payload.push(u8::try_from(svid.len()).unwrap());
                    payload.extend_from_slice(&svid);
                    let mut frame = vec![0u8];
                    frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
                    frame.extend_from_slice(&payload);

                    let resp = http::Response::builder()
                        .status(200)
                        .header("content-type", "application/grpc")
                        .body(())
                        .unwrap();
                    let mut send = respond.send_response(resp, false).unwrap();
                    send.send_data(Bytes::from(frame), false).unwrap();
                    let mut trailers = http::HeaderMap::new();
                    trailers.insert("grpc-status", "0".parse().unwrap());
                    send.send_trailers(trailers).unwrap();
                }
            }
        });

        let provider = SpiffeSocketSubjectProvider::new(
            Some(&sock_path),
            vec!["https://api.anthropic.com".to_owned()],
            None,
        )
        .unwrap();
        let subject = provider.fetch_subject_token().await.unwrap();
        assert_eq!(subject.kind, SubjectTokenKind::Jwt);
        assert_eq!(subject.token.as_str(), "hdr.spiffe.proof");
        server_task.abort();

        // Stalled UDS server must time out cleanly rather than hanging indefinitely.
        let stalled_sock = dir.path().join("stalled.sock");
        let stalled_listener = tokio::net::UnixListener::bind(&stalled_sock).unwrap();
        let stalled_task = tokio::spawn(async move {
            if let Ok((_stream, _)) = stalled_listener.accept().await {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        });
        let err = crate::spiffe_source::fetch_spiffe_jwt_unix_with_timeout(
            &stalled_sock,
            &["aud".to_owned()],
            None,
            std::time::Duration::from_millis(50),
        )
        .await
        .expect_err("stalled UDS server must timeout");
        assert!(err.to_string().contains("timed out"), "{err}");
        stalled_task.abort();
    }

    #[test]
    fn eks_pod_identity_link_local_endpoints_are_allowed_by_local_transport() {
        assert!(crate::transport::is_local_metadata_or_loopback(
            &Url::parse("http://169.254.170.23/v1/credentials").unwrap()
        ));
        assert!(crate::transport::is_local_metadata_or_loopback(
            &Url::parse("http://[fd00:ec2::23]/v1/credentials").unwrap()
        ));
        assert!(!crate::transport::is_local_metadata_or_loopback(
            &Url::parse("http://169.254.170.99/v1/credentials").unwrap()
        ));
    }

    #[test]
    fn resolve_wif_config_handles_identities_constraints_and_audience_derivation() {
        use cc_lb_config::{UpstreamWifIdentityConfig, UpstreamWifIdentityKind, WifTargetProvider};
        use cc_lb_domain::OpenaiSubjectTokenType;

        let runtime_cfg = UpstreamWifConfig {
            enabled: true,
            allowed_file_roots: vec![PathBuf::from("/var/run/secrets/wif")],
            allowed_upstream_hosts: vec![],
            allow_k8s_token_request: true,
            allow_cloud_metadata: true,
            allow_spiffe_socket: false,
            spiffe_socket_path: None,
            identities: vec![
                UpstreamWifIdentityConfig {
                    id: "k8s-prod".to_owned(),
                    label: Some("Cluster SA".to_owned()),
                    kind: UpstreamWifIdentityKind::K8sTokenRequest,
                    allowed_providers: vec![
                        WifTargetProvider::Anthropic,
                        WifTargetProvider::Openai,
                    ],
                    fixed_audience: None,
                    issuer_url: Some("https://oidc.eks.us-east-1.amazonaws.com/id/EX1".to_owned()),
                    jwks_public_hint: Some(true),
                    path: None,
                    namespace: Some("cc-lb".to_owned()),
                    service_account: Some("proxy".to_owned()),
                    expiration_seconds: Some(900),
                    region: None,
                    client_id: None,
                    object_id: None,
                    msi_res_id: None,
                    spiffe_id: None,
                    socket_path: None,
                },
                UpstreamWifIdentityConfig {
                    id: "aws-role".to_owned(),
                    label: None,
                    kind: UpstreamWifIdentityKind::AwsSts,
                    allowed_providers: vec![],
                    fixed_audience: None,
                    issuer_url: None,
                    jwks_public_hint: None,
                    path: None,
                    namespace: None,
                    service_account: None,
                    expiration_seconds: None,
                    region: Some("us-east-1".to_owned()),
                    client_id: None,
                    object_id: None,
                    msi_res_id: None,
                    spiffe_id: None,
                    socket_path: None,
                },
                UpstreamWifIdentityConfig {
                    id: "azure-mi".to_owned(),
                    label: None,
                    kind: UpstreamWifIdentityKind::AzureImds,
                    allowed_providers: vec![],
                    fixed_audience: None,
                    issuer_url: Some("https://sts.windows.net/t1/".to_owned()),
                    jwks_public_hint: None,
                    path: None,
                    namespace: None,
                    service_account: None,
                    expiration_seconds: None,
                    region: None,
                    client_id: Some("cid-1".to_owned()),
                    object_id: None,
                    msi_res_id: None,
                    spiffe_id: None,
                    socket_path: None,
                },
            ],
        };

        let ant_cfg = WifConfig::for_identity(
            "k8s-prod",
            WifExchangeConfig::AnthropicRfc7523 {
                federation_rule_id: "fdrl_1".to_owned(),
                organization_id: "org_1".to_owned(),
                service_account_id: "svac_1".to_owned(),
                workspace_id: None,
                expected_audience: "https://api.anthropic.com".to_owned(),
            },
        );
        let resolved = resolve_wif_config(UpstreamKind::AnthropicApiKey, &ant_cfg, &runtime_cfg)
            .expect("k8s-prod resolves for anthropic");
        assert_eq!(resolved.identity_id.as_deref(), Some("k8s-prod"));
        assert!(matches!(
            resolved.subject_source,
            WifSubjectSource::K8sTokenRequest { ref audience, .. } if audience == "https://api.anthropic.com"
        ));

        // Restricted provider must fail.
        let vtx_with_restricted = WifConfig::for_identity(
            "k8s-prod",
            WifExchangeConfig::GoogleSts {
                workload_identity_provider: "//iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/p/providers/k".to_owned(),
                expected_audience: None,
                service_account_email: None,
                quota_project_id: None,
                scopes: vec![],
            },
        );
        assert!(
            resolve_wif_config(
                UpstreamKind::VertexCredential,
                &vtx_with_restricted,
                &runtime_cfg
            )
            .is_err()
        );

        // aws_sts cannot pair with OpenAI even when allowed_providers is empty.
        let aws_openai = WifConfig::for_identity(
            "aws-role",
            WifExchangeConfig::OpenaiRfc8693 {
                identity_provider_id: "wip_1".to_owned(),
                service_account_id: "svc_1".to_owned(),
                subject_token_type: OpenaiSubjectTokenType::Jwt,
                expected_audience: "https://api.openai.com/v1".to_owned(),
            },
        );
        assert!(resolve_wif_config(UpstreamKind::OpenaiApiKey, &aws_openai, &runtime_cfg).is_err());

        // azure_imds + google_sts derives Azure IMDS resource from exchange.expected_audience.
        let azure_vtx = WifConfig::for_identity(
            "azure-mi",
            WifExchangeConfig::GoogleSts {
                workload_identity_provider: "//iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/p/providers/entra".to_owned(),
                expected_audience: Some("api://app-123".to_owned()),
                service_account_email: None,
                quota_project_id: Some("qproj".to_owned()),
                scopes: vec![],
            },
        );
        let resolved_azure =
            resolve_wif_config(UpstreamKind::VertexCredential, &azure_vtx, &runtime_cfg)
                .expect("azure + google_sts resolves with custom expected_audience");
        assert!(matches!(
            resolved_azure.subject_source,
            WifSubjectSource::AzureImds { ref resource, client_id: Some(ref cid), .. }
            if resource == "api://app-123" && cid == "cid-1"
        ));
    }

    #[test]
    fn classify_issuer_reachability_distinguishes_public_private_and_hints() {
        assert_eq!(
            classify_issuer_reachability(
                Some("https://oidc.eks.us-east-1.amazonaws.com/id/ABC"),
                None
            ),
            IssuerReachability::Public
        );
        assert_eq!(
            classify_issuer_reachability(
                Some("https://kubernetes.default.svc.cluster.local"),
                None
            ),
            IssuerReachability::Private
        );
        assert_eq!(
            classify_issuer_reachability(Some("https://10.0.1.5:6443"), None),
            IssuerReachability::Private
        );
        assert_eq!(
            classify_issuer_reachability(Some("https://cluster.example.com"), Some(false)),
            IssuerReachability::Private
        );
        assert_eq!(
            classify_issuer_reachability(Some("https://kubernetes.default.svc"), Some(true)),
            IssuerReachability::Public
        );
        assert_eq!(
            classify_issuer_reachability(None, None),
            IssuerReachability::Unknown
        );
    }
}
