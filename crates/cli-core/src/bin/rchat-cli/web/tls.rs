//! A slow client cannot block a subsequent TLS handshake.
use super::{Exit, Result};
use axum::serve::Listener;
use std::{
    io::{self, Read},
    net::SocketAddr,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    task::JoinSet,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        crypto::aws_lc_rs,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
    server::TlsStream,
};
use zeroize::Zeroizing;

fn pem(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    const MAX: u64 = 1024 * 1024;
    let file = std::fs::File::open(path).map_err(|_| Exit::Usage)?;
    if !file.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX) {
        return Err(Exit::Usage);
    }
    let mut bytes = Zeroizing::new(Vec::new());
    file.take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Exit::Error)?;
    if bytes.len() > MAX as usize {
        return Err(Exit::Usage);
    }
    Ok(bytes)
}

pub(super) fn load(cert: &Path, key: &Path) -> Result<TlsAcceptor> {
    let chain = CertificateDer::pem_slice_iter(&pem(cert)?)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| Exit::Usage)?;
    let key = PrivateKeyDer::from_pem_slice(&pem(key)?).map_err(|_| Exit::Usage)?;
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| Exit::Error)?
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .map_err(|_| Exit::Usage)?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

type Peer = (TlsStream<TcpStream>, SocketAddr);

pub(super) struct Https {
    tcp: TcpListener,
    tls: TlsAcceptor,
    pending: JoinSet<Option<Peer>>,
}

impl Https {
    pub(super) fn new(tcp: TcpListener, tls: TlsAcceptor) -> Self {
        Self {
            tcp,
            tls,
            pending: JoinSet::new(),
        }
    }
}

impl Listener for Https {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> Peer {
        loop {
            tokio::select! {
                Some(result) = self.pending.join_next(), if !self.pending.is_empty() => {
                    if let Ok(Some(peer)) = result { return peer; }
                }
                (socket, addr) = Listener::accept(&mut self.tcp), if self.pending.len() < 64 => {
                    let acceptor = self.tls.clone();
                    self.pending.spawn(async move {
                        let accepted = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(socket)).await;
                        Some((accepted.ok()?.ok()?, addr))
                    });
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }
}
