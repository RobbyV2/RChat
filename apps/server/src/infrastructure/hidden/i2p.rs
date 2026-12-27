//! Check the operator's own destination through its dedicated local HTTP
//! proxy. The operator runs the tunnel. RChat supplies no route to the open
//! internet, public resolver or alternate proxy.

use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use rchat_netcard::wire::route::Kind;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

#[cfg(test)]
mod tests;

/// Use exactly the host syntax accepted by a signed I2P card route.
pub(super) fn valid_host(host: &str) -> bool {
    rchat_netcard::valid_hidden_host(Kind::I2p, host)
}

/// The enclosing verifier selects the configured pair and checks the proof
/// and signed card before publishing. Only the numeric proxy address reaches
/// the socket connector. The I2P name is part of the fixed HTTP request.
pub(super) async fn challenge(
    endpoint: SocketAddr,
    host: &str,
    nonce: &str,
) -> io::Result<Vec<u8>> {
    via_proxy(endpoint, host, nonce, TcpStream::connect).await
}

async fn via_proxy<S, F>(
    endpoint: SocketAddr,
    host: &str,
    nonce: &str,
    connect: impl FnOnce(SocketAddr) -> F,
) -> io::Result<Vec<u8>>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    F: Future<Output = io::Result<S>>,
{
    let local = match endpoint {
        SocketAddr::V4(addr) => *addr.ip() == Ipv4Addr::LOCALHOST,
        SocketAddr::V6(addr) => {
            addr.ip().is_loopback() && addr.scope_id() == 0 && addr.flowinfo() == 0
        }
    };
    if !local || endpoint.port() == 0 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Invalid I2P HTTP proxy",
        ));
    }
    if !valid_host(host) || !super::http::token(nonce) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Invalid I2P card challenge",
        ));
    }

    // This deadline covers just the local socket. The shared verifier
    // separately budgets the much slower I2P response.
    let stream = tokio::time::timeout(Duration::from_secs(5), connect(endpoint)).await??;
    super::request(stream, host, nonce).await
}
