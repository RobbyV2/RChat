//! HTTPS on the existing listener, including WebSocket upgrades.
use super::proxy_protocol::{Connection, ProxyListener};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use arc_swap::ArcSwap;
use axum::serve::Listener;
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use rchat_settings::{Env, items as st};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, server::TlsStream};

use crate::config::storage::pem_file;

#[derive(Clone)]
pub(crate) struct Files {
    chain: String,
    key: String,
}

impl Files {
    pub(crate) fn from_env(env: &Env<'_>) -> Result<Option<Self>> {
        match (
            env.raw(&st::TLS_CERT_FILE.setting),
            env.raw(&st::TLS_KEY_FILE.setting),
        ) {
            (None, None) => Ok(None),
            (Some(chain), Some(key)) => Ok(Some(Self { chain, key })),
            _ => bail!("Set both TLS_CERT_FILE and TLS_KEY_FILE, or neither."),
        }
    }

    fn chain(&self) -> Result<Vec<CertificateDer<'static>>> {
        let chain = pem_file("TLS_CERT_FILE", &self.chain)?;
        let chain = CertificateDer::pem_slice_iter(&chain)
            .collect::<Result<Vec<_>, _>>()
            .context("Invalid PEM in TLS_CERT_FILE")?;
        if chain.is_empty() {
            bail!("TLS_CERT_FILE contains no certificates");
        }
        Ok(chain)
    }

    pub(super) fn probe_client(&self) -> Result<rustls::ClientConfig> {
        let builder = rustls::ClientConfig::builder();
        let pin = ListenerCert {
            leaf: self.chain()?.remove(0),
            algorithms: builder.crypto_provider().signature_verification_algorithms,
        };
        Ok(builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(pin))
            .with_no_client_auth())
    }

    fn read(&self) -> Result<ServerConfig> {
        let chain = self.chain()?;
        let key = pem_file("TLS_KEY_FILE", &self.key)?;
        let key = PrivateKeyDer::from_pem_slice(&key).context("Invalid PEM in TLS_KEY_FILE")?;
        let mut config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .context("TLS_CERT_FILE and TLS_KEY_FILE must form a valid pair")?;
        // Backend TLS must preserve HTTP/1.1 Upgrade for the WebSocket routes.
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(config)
    }

    pub(crate) async fn open(&self) -> Result<Arc<ArcSwap<ServerConfig>>> {
        let files = self.clone();
        let config = tokio::task::spawn_blocking(move || files.read()).await??;
        Ok(Arc::new(ArcSwap::from_pointee(config)))
    }

    /// Read through symlinks afresh on every pass. Kubernetes rotates Secrets by replacing
    /// the target directory. A bad pair never replaces a working one.
    pub(crate) async fn refresh(self, current: Arc<ArcSwap<ServerConfig>>) {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let files = self.clone();
            match tokio::task::spawn_blocking(move || files.read()).await {
                Ok(Ok(config)) => current.store(Arc::new(config)),
                Ok(Err(e)) => tracing::warn!("Keeping the current TLS certificate: {e}"),
                Err(e) => tracing::warn!("Could not reload TLS files: {e}"),
            }
        }
    }
}

// The listener certificate normally names the public host. Local probes authenticate
// its exact leaf and verify the handshake with the same provider as the server.
#[derive(Debug)]
struct ListenerCert {
    leaf: CertificateDer<'static>,
    algorithms: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl rustls::client::danger::ServerCertVerifier for ListenerCert {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if leaf != &self.leaf {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        }
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, signature, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, signature, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

type Accepted = (TlsStream<TcpStream>, Connection);

pub(crate) struct Https {
    tcp: ProxyListener,
    config: Arc<ArcSwap<ServerConfig>>,
    pending: FuturesUnordered<BoxFuture<'static, Option<Accepted>>>,
}

impl Https {
    pub(crate) fn new(tcp: ProxyListener, config: Arc<ArcSwap<ServerConfig>>) -> Self {
        Self {
            tcp,
            config,
            pending: FuturesUnordered::new(),
        }
    }
}

impl Listener for Https {
    type Io = TlsStream<TcpStream>;
    type Addr = Connection;

    async fn accept(&mut self) -> Accepted {
        // A peer that sends no ClientHello occupies one bounded slot. Dropping the listener
        // also drops every pending handshake, including on a failed start.
        loop {
            tokio::select! {
                Some(done) = self.pending.next(), if !self.pending.is_empty() => {
                    if let Some(accepted) = done {
                        return accepted;
                    }
                }
                (socket, peer) = Listener::accept(&mut self.tcp), if self.pending.len() < 256 => {
                    let acceptor = TlsAcceptor::from(self.config.load_full());
                    self.pending.push(Box::pin(async move {
                        let result = tokio::time::timeout(
                            Duration::from_secs(10), acceptor.accept(socket)
                        ).await;
                        Some((result.ok()?.ok()?, peer))
                    }));
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Connection> {
        self.tcp.local_addr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_tls_file_alone_stops_the_start() {
        for setting in ["TLS_CERT_FILE", "TLS_KEY_FILE"] {
            let config = crate::config::AppConfig::from_map(&[(setting, "a.pem")]);
            let error = config.unwrap_err().to_string();
            assert!(error.contains("TLS_CERT_FILE") && error.contains("TLS_KEY_FILE"));
        }
    }

    #[tokio::test]
    #[ignore = "needs a TLS_CERT_FILE and TLS_KEY_FILE for localhost signed by RCHAT_TEST_CA"]
    async fn a_silent_peer_does_not_delay_websocket_upgrades() {
        use rustls::pki_types::ServerName;
        use tokio_rustls::TlsConnector;

        crate::install_tls_provider();
        let files = Files::from_env(&Env::new(&crate::config::test_env))
            .unwrap()
            .unwrap();
        let cert = files.open().await.unwrap();
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        let mut listener = Https::new(ProxyListener::new(tcp, Default::default()), cert);
        let ca = std::fs::read(crate::config::test_env("RCHAT_TEST_CA").unwrap()).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        for item in CertificateDer::pem_slice_iter(&ca) {
            roots.add(item.unwrap()).unwrap();
        }
        let mut client = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        client.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let connector = TlsConnector::from(Arc::new(client));
        let _silent = TcpStream::connect(addr).await.unwrap();
        let socket = TcpStream::connect(addr).await.unwrap();
        let peer = socket.local_addr().unwrap();
        let handshake = connector.connect(ServerName::try_from("localhost").unwrap(), socket);
        tokio::time::timeout(Duration::from_secs(3), async {
            let (result, (stream, address)) = tokio::join!(handshake, listener.accept());
            assert_eq!(address.peer, peer);
            assert!(address.source.is_none());
            assert_eq!(
                result.unwrap().get_ref().1.alpn_protocol(),
                Some(&b"http/1.1"[..])
            );
            assert_eq!(stream.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
        })
        .await
        .unwrap();
    }
}
