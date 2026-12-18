use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use axum::serve::Listener;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use thiserror::Error;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc};
use tokio::task::JoinHandle;
use tokio_rustls::server::TlsStream;
use tokio_util::sync::CancellationToken;

/// Default maximum time permitted for a TLS client to complete the handshake
/// before the connection is aborted and dropped.
pub const DEFAULT_TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_TLS_HANDSHAKES: usize = 512;
const READY_TLS_CHANNEL_CAPACITY: usize = 256;

pub struct TlsState {
    pub config: ArcSwap<rustls::ServerConfig>,
    pub cert_path: PathBuf,
    pub key_path: PathBuf,
    metrics: TlsReloadMetrics,
}

impl TlsState {
    pub fn from_paths(
        cert_path: impl AsRef<Path>,
        key_path: impl AsRef<Path>,
    ) -> Result<Self, TlsError> {
        let cert_path = cert_path.as_ref().to_path_buf();
        let key_path = key_path.as_ref().to_path_buf();
        let config = load_certs(&cert_path, &key_path)?;

        Ok(Self {
            config: ArcSwap::from_pointee(config),
            cert_path,
            key_path,
            metrics: TlsReloadMetrics,
        })
    }

    pub fn reload(&self) -> Result<(), TlsError> {
        match load_certs(&self.cert_path, &self.key_path) {
            Ok(config) => {
                self.config.store(Arc::new(config));
                self.metrics.record("success");
                Ok(())
            }
            Err(error) => {
                self.metrics.record("failure");
                Err(error)
            }
        }
    }

    pub fn current(&self) -> Arc<rustls::ServerConfig> {
        self.config.load_full()
    }
}

#[derive(Clone)]
pub struct ReloadableAcceptor(Arc<TlsState>);

impl ReloadableAcceptor {
    pub fn new(state: Arc<TlsState>) -> Self {
        Self(state)
    }

    pub fn accept<IO>(&self, stream: IO) -> tokio_rustls::Accept<IO>
    where
        IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        tokio_rustls::TlsAcceptor::from(self.0.current()).accept(stream)
    }
}

pub struct ReloadableListener {
    local_addr: Result<std::net::SocketAddr, io::ErrorKind>,
    ready_rx: mpsc::Receiver<(TlsStream<TcpStream>, std::net::SocketAddr)>,
    cancel: CancellationToken,
    accept_task: JoinHandle<()>,
}

impl ReloadableListener {
    pub fn new(listener: TcpListener, state: Arc<TlsState>) -> Self {
        Self::with_handshake_timeout(listener, state, DEFAULT_TLS_HANDSHAKE_TIMEOUT)
    }

    pub fn with_handshake_timeout(
        listener: TcpListener,
        state: Arc<TlsState>,
        handshake_timeout: Duration,
    ) -> Self {
        let local_addr = listener.local_addr().map_err(|err| err.kind());
        let handshake_timeout = if handshake_timeout.is_zero() {
            DEFAULT_TLS_HANDSHAKE_TIMEOUT
        } else {
            handshake_timeout
        };
        let (ready_tx, ready_rx) = mpsc::channel(READY_TLS_CHANNEL_CAPACITY);
        let cancel = CancellationToken::new();
        let loop_cancel = cancel.clone();
        let acceptor = ReloadableAcceptor::new(state);
        let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_TLS_HANDSHAKES));

        let accept_task = tokio::spawn(async move {
            loop {
                let (stream, addr) = tokio::select! {
                    biased;
                    _ = loop_cancel.cancelled() => break,
                    accepted = listener.accept() => match accepted {
                        Ok(connection) => connection,
                        Err(error) => {
                            handle_accept_error(error).await;
                            continue;
                        }
                    }
                };

                let Ok(permit) = Arc::clone(&semaphore).try_acquire_owned() else {
                    tracing::warn!(
                        %addr,
                        max_concurrent = MAX_CONCURRENT_TLS_HANDSHAKES,
                        "TLS handshake concurrency limit reached; dropping connection"
                    );
                    drop(stream);
                    continue;
                };

                let task_cancel = loop_cancel.child_token();
                let acceptor = acceptor.clone();
                let ready_tx = ready_tx.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    tokio::select! {
                        biased;
                        _ = task_cancel.cancelled() => {}
                        result = tokio::time::timeout(handshake_timeout, acceptor.accept(stream)) => {
                            match result {
                                Ok(Ok(tls_stream)) => {
                                    tokio::select! {
                                        biased;
                                        _ = task_cancel.cancelled() => {}
                                        _ = ready_tx.send((tls_stream, addr)) => {}
                                    }
                                }
                                Ok(Err(error)) => {
                                    tracing::warn!(%addr, error = %error, "TLS handshake failed");
                                }
                                Err(_) => {
                                    tracing::warn!(
                                        %addr,
                                        timeout_ms = handshake_timeout.as_millis() as u64,
                                        "TLS handshake timed out"
                                    );
                                }
                            }
                        }
                    }
                });
            }
        });

        Self {
            local_addr,
            ready_rx,
            cancel,
            accept_task,
        }
    }
}

impl Drop for ReloadableListener {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.accept_task.abort();
    }
}

impl Listener for ReloadableListener {
    type Io = TlsStream<TcpStream>;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready_rx.recv().await {
            Some(connection) => connection,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.local_addr.map_err(io::Error::from)
    }
}

pub fn load_certs(cert_path: &Path, key_path: &Path) -> Result<rustls::ServerConfig, TlsError> {
    let certs = load_certificate_chain(cert_path)?;
    let key = load_private_key(key_path)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|source| TlsError::BuildConfig { source })?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|source| TlsError::BuildConfig { source })?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

fn load_certificate_chain(path: &Path) -> Result<Vec<CertificateDer<'static>>, TlsError> {
    let bytes = std::fs::read(path).map_err(|source| TlsError::ReadFile {
        path: path.to_path_buf(),
        source,
    })?;
    let mut reader = std::io::BufReader::new(bytes.as_slice());
    let certs = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| TlsError::ParseCert {
            path: path.to_path_buf(),
            source,
        })?;

    if certs.is_empty() {
        return Err(TlsError::NoCertificates {
            path: path.to_path_buf(),
        });
    }

    Ok(certs)
}

fn load_private_key(path: &Path) -> Result<PrivateKeyDer<'static>, TlsError> {
    let bytes = std::fs::read(path).map_err(|source| TlsError::ReadFile {
        path: path.to_path_buf(),
        source,
    })?;

    if let Some(key) = first_pkcs8_key(&bytes, path)? {
        return Ok(PrivateKeyDer::from(key));
    }

    if let Some(key) = first_rsa_key(&bytes, path)? {
        return Ok(PrivateKeyDer::from(key));
    }

    Err(TlsError::NoPrivateKey {
        path: path.to_path_buf(),
    })
}

fn first_pkcs8_key(
    bytes: &[u8],
    path: &Path,
) -> Result<Option<rustls::pki_types::PrivatePkcs8KeyDer<'static>>, TlsError> {
    let mut reader = std::io::BufReader::new(bytes);
    let key = rustls_pemfile::pkcs8_private_keys(&mut reader)
        .next()
        .transpose()
        .map_err(|source| TlsError::ParseKey {
            path: path.to_path_buf(),
            source,
        })?;
    Ok(key)
}

fn first_rsa_key(
    bytes: &[u8],
    path: &Path,
) -> Result<Option<rustls::pki_types::PrivatePkcs1KeyDer<'static>>, TlsError> {
    let mut reader = std::io::BufReader::new(bytes);
    let key = rustls_pemfile::rsa_private_keys(&mut reader)
        .next()
        .transpose()
        .map_err(|source| TlsError::ParseKey {
            path: path.to_path_buf(),
            source,
        })?;
    Ok(key)
}

async fn handle_accept_error(error: io::Error) {
    if matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    ) {
        return;
    }

    tracing::error!(error = %error, "accept error");
    tokio::time::sleep(Duration::from_secs(1)).await;
}

#[derive(Clone, Copy)]
struct TlsReloadMetrics;

impl TlsReloadMetrics {
    fn record(self, outcome: &'static str) {
        metrics::counter!("cc_lb_tls_reload_total", "outcome" => outcome).increment(1);
    }
}

#[derive(Debug, Error)]
pub enum TlsError {
    #[error("failed to read TLS file {path}: {source}")]
    ReadFile {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to parse certificate PEM {path}: {source}")]
    ParseCert {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to parse private key PEM {path}: {source}")]
    ParseKey {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("certificate PEM contains no certificates: {path}")]
    NoCertificates { path: PathBuf },
    #[error("private key PEM contains no PKCS#8 or RSA private key: {path}")]
    NoPrivateKey { path: PathBuf },
    #[error("failed to build TLS server config: {source}")]
    BuildConfig {
        #[source]
        source: rustls::Error,
    },
}
